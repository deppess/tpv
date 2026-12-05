/* Drawing one frame: pages, contents panel and the frame with its status bar */

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Write};
use std::time::{Duration, Instant};

use crossterm::cursor::MoveTo;
use crossterm::style::{
    Color, Print, ResetColor, SetBackgroundColor, SetForegroundColor,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate,
};
use crossterm::{execute, queue};
use std::sync::mpsc::Receiver;

use crate::app::*;
use crate::drivers::commands::{ClearImages, PointerShape, SetPointerShape};
use crate::drivers::graphics;
use crate::outline::{breadcrumb, current_section};
use crate::state::*;
use crate::theme::{paint, Slot};
use crate::threads::renderer::Renderer;
use crate::ui::{self, toc_visible, viewport, Segment, TocRow};
use crate::viewer::*;

pub fn write_error(e: io::Error) -> String {
    format!("Could not write to the terminal: {}", e)
}

/* Longest wait for kitty to confirm placing a page */
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(500);

/* Draws one frame in a synchronized update and returns the pages placed in it, whose
 * answers from kitty are due. Text is drawn every time; page images only when they
 * differ from the last frame's, so that a frame that only changes text
 * (prompts, the contents panel, the status bar) costs kitty no image work. */
pub fn draw_frame(
    viewer: &mut Viewer,
    renderer: &Renderer,
    app: &mut App,
) -> Result<HashMap<usize, usize>, String> {
    let shown = Shown {
        pages: viewer.plan_pages(renderer),
        tints: tints(app),
    };
    let Changes {
        clear,
        pages,
        tints,
        hide,
    } = changes(app.shown.as_ref(), &shown);

    let mut out = io::stdout();
    queue!(out, BeginSynchronizedUpdate).map_err(write_error)?;
    if clear {
        queue!(out, ClearImages).map_err(write_error)?;
    }
    /* Erase from the top-left corner down, never the whole display: in kitty,
     * erasing the whole display (ED 2) also deletes images that have no placement
     * yet, i.e. pages uploaded since the last frame, so they could never be shown */
    queue!(out, MoveTo(0, 0), Clear(ClearType::FromCursorDown)).map_err(write_error)?;

    let mut displayed = HashMap::new();
    for page in &pages {
        page.place()?;
        displayed.insert(page.image, page.page);
    }
    for t in &tints {
        graphics::terminal_graphics_place_tint(t.id, t.z, t.col, t.row, t.cols, t.rows)?;
    }
    for id in hide {
        graphics::terminal_graphics_hide(id)?;
    }
    viewer.layout_answers();
    draw_answer_covers(&mut out, viewer, app.inverse).map_err(write_error)?;
    app.shown = Some(shown);
    if let Mode::Help { scroll } = app.mode {
        ui::draw_help(&app.help, scroll).map_err(write_error)?;
    }

    let (page, y) = viewer.reading_spot();
    let section = current_section(&app.toc.entries, page, y);
    if app.mode == Mode::Toc {
        draw_toc(app, section).map_err(write_error)?;
    }

    ui::draw_frame(&app.title, &status_segments(app, viewer, section))
        .map_err(write_error)?;
    queue!(out, EndSynchronizedUpdate).map_err(write_error)?;
    out.flush().map_err(write_error)?;
    Ok(displayed)
}

/* Clearing the terminal text cells on the next frame reveals the existing image. */
fn draw_answer_covers(
    out: &mut impl Write,
    viewer: &Viewer,
    inverse: bool,
) -> io::Result<()> {
    let mut covers = viewer.folded_answers().peekable();
    if covers.peek().is_none() {
        return Ok(());
    }
    let (paper, ink) = if inverse {
        (
            paint(Slot::PagesDarkBackground)
                .rgb()
                .unwrap_or([30, 30, 36]),
            paint(Slot::PagesDarkText).rgb().unwrap_or([220, 220, 224]),
        )
    } else {
        ([255, 255, 255], [57, 78, 97])
    };
    let rgb = |[r, g, b]: [u8; 3]| Color::Rgb { r, g, b };
    let tint = std::array::from_fn(|i| {
        ((u16::from(paper[i]) * 7 + u16::from(ink[i])) / 8) as u8
    });
    queue!(out, SetForegroundColor(rgb(ink)))?;
    for cover in covers {
        let width = cover.columns.len();
        let label = match cover.number {
            Some(number) => format!("▸ {number} · Answer "),
            None => "▸ Answer ".to_owned(),
        };
        let label = ui::truncate(&label, width);
        let spaces = " ".repeat(width);
        let mut rows = cover.rows.clone();
        if let Some(first) = rows.next() {
            let pad = &spaces[ui::columns(&label)..];
            queue!(
                out,
                MoveTo(cover.columns.start, first),
                SetBackgroundColor(rgb(tint)),
                Print(label),
                SetBackgroundColor(rgb(paper)),
                Print(pad)
            )?;
        }
        for row in rows {
            queue!(out, MoveTo(cover.columns.start, row), Print(&spaces))?;
        }
    }
    queue!(out, ResetColor)
}

/* Tints under the see-through panels on screen */
fn tints(app: &App) -> Vec<Tint> {
    let vp = viewport();
    let mut tints = Vec::new();
    let mut add = |slot, id, z, (left, top, width, height): (u16, u16, u16, u16)| {
        if paint(slot).see_through() && width > 0 && height > 0 {
            tints.push(Tint {
                id,
                z,
                col: left as usize + 1,
                row: top as usize + 1,
                cols: width as usize,
                rows: height as usize,
            });
        }
    };
    match app.mode {
        Mode::Toc => {
            let vp = viewport();
            let width = ui::toc_width(&vp);
            add(
                Slot::ContentsBackground,
                graphics::CONTENTS_TINT_ID,
                graphics::PANEL_Z,
                (vp.col, vp.row, width, vp.rows),
            );
            let toc = &app.toc;
            let row = toc
                .rows()
                .iter()
                .position(|&r| r == toc.selected)
                .and_then(|i| i.checked_sub(toc.scroll))
                .filter(|&i| i < toc_visible(&vp));
            if let Some(row) = row {
                add(
                    Slot::ContentsSelected,
                    graphics::SELECTED_TINT_ID,
                    graphics::SELECTED_Z,
                    (
                        vp.col + 1,
                        vp.row + 1 + row as u16,
                        width.saturating_sub(2),
                        1,
                    ),
                );
            }
        }
        Mode::Help { .. } => add(
            Slot::HelpBackground,
            graphics::HELP_TINT_ID,
            graphics::PANEL_Z,
            ui::help_rect(&vp, &app.help),
        ),
        _ => (),
    }
    tints
}

/* Sends the one-pixel images that tint see-through panels */
pub fn send_tints() {
    for (slot, id) in [
        (Slot::ContentsBackground, graphics::CONTENTS_TINT_ID),
        (Slot::ContentsSelected, graphics::SELECTED_TINT_ID),
        (Slot::HelpBackground, graphics::HELP_TINT_ID),
    ] {
        let p = paint(slot);
        if let (true, Some([r, g, b]), Some(a)) = (p.see_through(), p.rgb(), p.alpha()) {
            let _ = graphics::terminal_graphics_send_pixel(id, [r, g, b, a]);
        }
    }
}

/* The pieces of the bottom border, left to right. `section` is the outline entry
 * being read. */
pub fn status_segments(
    app: &App,
    viewer: &Viewer,
    section: Option<usize>,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    match &app.mode {
        Mode::Command(text) => {
            segments.push(Segment::new(format!(":{}▏", text), Slot::StatusCommand))
        }
        Mode::Search(text) => {
            segments.push(Segment::new(format!("/{}▏", text), Slot::StatusSearch))
        }
        Mode::Help { .. } => segments.push(Segment::new("HELP", Slot::StatusHelp)),
        Mode::Toc => segments.push(Segment::new("TOC", Slot::StatusContents)),
        Mode::Normal => segments.push(Segment::new("NOR", Slot::StatusNormal)),
    }
    if viewer.pages() > 0 {
        segments.push(Segment::new(viewer.page_status(), Slot::StatusText));
        segments.push(Segment::new(
            format!("{}%", viewer.zoom_percent()),
            Slot::StatusText,
        ));
    }
    if let Some(count) = app.count {
        segments.push(Segment::new(count.to_string(), Slot::StatusText));
    }
    if let Some(search) = &app.search {
        segments.push(Segment::new(search.status(), Slot::StatusMatches));
    }
    if let Some(message) = &app.message {
        segments.push(Segment::new(message.clone(), Slot::StatusMessage));
    }
    if let Some(link) = &app.link {
        segments.push(Segment::new(link.clone(), Slot::StatusLink));
    }
    /* Last, so the border cuts it before anything else */
    if let Some(i) = section {
        let chain = breadcrumb(&app.toc.entries, i);
        let shown = &chain[chain.len().saturating_sub(2)..];
        segments.push(Segment::new(shown.join(" › "), Slot::StatusSection));
    }
    segments
}

pub fn draw_toc(app: &App, section: Option<usize>) -> io::Result<()> {
    let toc = &app.toc;
    let rows = toc.rows();
    let visible: Vec<TocRow> = rows
        .iter()
        .skip(toc.scroll)
        .take(toc_visible(&viewport()))
        .map(|&i| {
            let entry = &toc.entries[i];
            TocRow {
                depth: entry.depth,
                marker: match (toc.has_children(i), toc.is_open(i)) {
                    (false, _) => ' ',
                    (true, true) => '▾',
                    (true, false) => '▸',
                },
                title: entry.title.clone(),
                label: entry.page.map(|p| (p + 1).to_string()).unwrap_or_default(),
                selected: i == toc.selected,
                current: Some(i) == section,
            }
        })
        .collect();
    let row = rows.iter().position(|&r| r == toc.selected).unwrap_or(0);
    let position = format!("{}/{}", (row + 1).min(rows.len()), rows.len());
    let footer = if toc.editing {
        format!("/{}▏", toc.filter)
    } else if !toc.filter.is_empty() {
        format!("/{} · Esc clears", toc.filter)
    } else {
        "⏎ go · ␣ peek · h/l fold · / find".to_owned()
    };
    ui::draw_toc(&visible, &position, &footer)
}

/* Sends the pointer shape when it changes */
pub fn set_pointer(app: &mut App, shape: PointerShape) {
    if app.pointer != shape {
        app.pointer = shape;
        /* Only looks; a failed write shows up when the frame is drawn */
        let _ = execute!(io::stdout(), SetPointerShape(shape));
    }
}

/* Reads kitty's answer for every page placed in the last frame and sends a page again
 * when kitty no longer has it. Never waits on the terminal for good: a missing answer
 * must not freeze the viewer. */
pub fn check_placements(
    answers: &Receiver<String>,
    displayed: HashMap<usize, usize>,
    viewer: &mut Viewer,
    app: &mut App,
) {
    for (page, error) in placement_results(answers, displayed) {
        if let Some(error) = error {
            if !viewer.render_again(page) {
                app.message =
                    Some(format!("the terminal rejects page {}: {}", page + 1, error));
                crate::threads::wake(crate::threads::Wake::Redraw);
            }
        } else {
            viewer.placement_ok(page);
        }
    }
}

/* Replies identify images, not pages. A late reply from another frame must not
 * trigger a retry of an unrelated page. */
fn placement_results(
    answers: &Receiver<String>,
    mut displayed: HashMap<usize, usize>,
) -> BTreeMap<usize, Option<String>> {
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    let mut results = BTreeMap::new();
    while !displayed.is_empty() && Instant::now() < deadline {
        let Ok(reply) =
            answers.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        let Some((fields, result)) =
            reply.strip_prefix('G').and_then(|r| r.split_once(';'))
        else {
            continue;
        };
        let id = fields
            .split(',')
            .find_map(|f| f.strip_prefix("i=")?.parse::<usize>().ok());
        if let Some(page) = id.and_then(|id| displayed.remove(&id)) {
            let error = results.entry(page).or_insert(None);
            if result != "OK" {
                *error = Some(result.to_owned());
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_and_reordered_image_replies_do_not_retry_another_page() {
        let (send, receive) = std::sync::mpsc::channel();
        for reply in ["Gi=3;ENOENT", "Gi=13;ENOENT", "Gi=11;OK", "Gi=12;OK"] {
            send.send(reply.into()).unwrap();
        }
        drop(send);
        let placed = HashMap::from([(11, 67), (12, 68), (13, 68)]);
        assert_eq!(
            placement_results(&receive, placed),
            BTreeMap::from([(67, None), (68, Some("ENOENT".into()))])
        );
    }
}
