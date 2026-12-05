/* Spots where a PDF explicitly gives the answers to exercises. */

use std::collections::HashMap;
use std::sync::Arc;

use mupdf::{
    text_page::{TextBlockType, TextPageFlags},
    Document, Page, Rect,
};

use crate::outline::OutlineEntry;

#[derive(Clone, Copy, Debug)]
struct Heading {
    area: Rect,
    answers: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    pub area: Rect,
    pub number: Option<u32>,
}

#[derive(Default)]
struct PageText {
    headings: Vec<Heading>,
    inline: Vec<Answer>,
    lines: Vec<(Rect, Option<u32>)>,
}

#[derive(Default)]
pub struct AnswerPages {
    sections: Vec<((usize, f32), (usize, f32))>,
    headings: HashMap<usize, Vec<Heading>>,
    masks: HashMap<usize, Arc<[Answer]>>,
    answer_sheet: Option<bool>,
}

fn answer_heading(text: &str) -> bool {
    matches!(
        text.trim_end_matches(':'),
        "answer key"
            | "answers to exercises"
            | "answers to selected exercises"
            | "answers to self-test exercises"
            | "solutions to exercises"
            | "solutions to selected exercises"
            | "try it now answers"
            | "try it now answers, continued"
    )
}

fn next_heading(text: &str) -> bool {
    matches!(
        text,
        "appendix"
            | "index"
            | "glossary"
            | "references"
            | "bibliography"
            | "practice programs"
            | "programming projects"
            | "chapter summary"
            | "chapter review"
            | "exercises"
    ) || (text.starts_with("section ") && text.ends_with(" exercises"))
}

impl AnswerPages {
    pub fn new(outline: &[OutlineEntry]) -> Self {
        let mut sections = Vec::new();
        for (i, entry) in outline.iter().enumerate() {
            let Some(page) = entry.page else { continue };
            if !answer_heading(&entry.title.to_lowercase()) {
                continue;
            }
            let Some(next) = outline[i + 1..]
                .iter()
                .find(|other| other.depth <= entry.depth && other.page.is_some())
            else {
                continue;
            };
            let start = (page, entry.top.unwrap_or(0.0));
            let end = (next.page.unwrap(), next.top.unwrap_or(0.0));
            if start < end {
                sections.push((start, end));
            }
        }
        Self {
            sections,
            ..Self::default()
        }
    }

    pub fn masks(
        &mut self,
        index: usize,
        page: &Page,
        document: &Document,
    ) -> &Arc<[Answer]> {
        if !self.masks.contains_key(&index) {
            let masks = page
                .bounds()
                .map(|bounds| {
                    let mut answers = self.find(index, page, document, bounds);
                    for answer in &mut answers {
                        answer.area = answer.area.translate(-bounds.x0, -bounds.y0);
                    }
                    answers.into()
                })
                .unwrap_or_default();
            self.masks.insert(index, masks);
        }
        &self.masks[&index]
    }

    fn find(
        &mut self,
        index: usize,
        page: &Page,
        document: &Document,
        bounds: Rect,
    ) -> Vec<Answer> {
        let text = page_lines(page, bounds);
        if index == 0 {
            self.answer_sheet = Some(sheet_title(&text));
        }
        let sheet = text.iter().any(|l| question_label(&l.text).is_some())
            && *self.answer_sheet.get_or_insert_with(|| {
                document
                    .load_page(0)
                    .ok()
                    .and_then(|page| {
                        Some(sheet_title(&page_lines(&page, page.bounds().ok()?)))
                    })
                    .unwrap_or(false)
            });
        let PageText {
            headings,
            inline: mut masks,
            lines,
        } = read_page(&text);
        self.headings.insert(index, headings.clone());
        let cells = table_answers(&text);
        if !cells.is_empty() {
            merge_items(&mut masks, cells);
            return masks;
        }
        if let Some(items) = numbered_key(&text) {
            merge_items(&mut masks, items);
            return masks;
        }
        if let Some(groups) = grouped_answers(page, &text, sheet) {
            merge_items(&mut masks, groups);
            return masks;
        }

        if let Some((start, end)) = self.sections.iter().find(|(start, end)| {
            start.0 <= index && (index < end.0 || (index == end.0 && end.1 > 0.0))
        }) {
            let top = if index == start.0 {
                headings
                    .iter()
                    .find(|h| h.answers)
                    .map_or(bounds.y0 + start.1, |h| h.area.y1)
            } else {
                bounds.y0
            };
            let bottom = if index == end.0 {
                bounds.y0 + end.1
            } else {
                bounds.y1
            };
            add_section(&mut masks, &lines, top, bottom);
            return masks;
        }

        /* Some books have no bookmarks. Look a few pages either way for a pair
         * of printed headings; the first numbered line also identifies a continuation. */
        const NEARBY: usize = 3;
        if lines.first().is_some_and(|(_, n)| n.is_some())
            || headings.iter().any(|h| h.answers)
        {
            let start = headings
                .iter()
                .find(|h| h.answers)
                .map(|h| (index, h.area.y1))
                .or_else(|| {
                    for previous in (index.saturating_sub(NEARBY)..index).rev() {
                        if let Some(h) = self.headings_at(previous, document).last() {
                            return h.answers.then_some((previous, h.area.y1));
                        }
                    }
                    None
                });
            if let Some((first, after)) = start {
                let last = (first + NEARBY)
                    .min(document.page_count().unwrap_or(0).saturating_sub(1).max(0)
                        as usize);
                for next in first..=last {
                    let end = self
                        .headings_at(next, document)
                        .iter()
                        .find(|h| !h.answers && (next > first || h.area.y0 > after));
                    if let Some(end) = end {
                        if index <= next {
                            let top = if index == first { after } else { bounds.y0 };
                            let bottom = if index == next {
                                end.area.y0
                            } else {
                                bounds.y1
                            };
                            add_section(&mut masks, &lines, top, bottom);
                        }
                        break;
                    }
                }
            }
        }
        masks
    }

    fn headings_at(&mut self, index: usize, document: &Document) -> &[Heading] {
        self.headings.entry(index).or_insert_with(|| {
            document
                .load_page(index as i32)
                .ok()
                .and_then(|page| {
                    Some(
                        page_lines(&page, page.bounds().ok()?)
                            .into_iter()
                            .filter_map(|line| heading(&line))
                            .collect(),
                    )
                })
                .unwrap_or_default()
        })
    }
}

fn add_section(
    masks: &mut Vec<Answer>,
    lines: &[(Rect, Option<u32>)],
    top: f32,
    bottom: f32,
) {
    let mut items: Vec<Answer> = Vec::new();
    for &(area, number) in lines {
        let middle = (area.y0 + area.y1) * 0.5;
        if middle < top || middle >= bottom {
            continue;
        }
        /* A confirmed key can start with the continuation of an answer from the
         * previous page, or have unnumbered paragraphs. Keep that text hidden too. */
        let new_paragraph = items.last().is_none_or(|item| {
            item.number.is_none() && area.y0 - item.area.y1 > area.height() * 0.5
        });
        if number.is_some() || new_paragraph {
            items.push(Answer { area, number });
        } else if let Some(item) = items.last_mut() {
            item.area = item.area.union(&area);
        }
    }
    merge_items(masks, items);
}

fn merge_items(masks: &mut Vec<Answer>, items: Vec<Answer>) {
    masks.retain(|m| {
        !items.iter().any(|item| {
            item.area
                .contains((m.area.x0 + m.area.x1) * 0.5, (m.area.y0 + m.area.y1) * 0.5)
        })
    });
    masks.extend(items);
    masks.sort_by(|a, b| a.area.y0.total_cmp(&b.area.y0));
}

struct Line {
    area: Rect,
    text: String,
    answer_x: Option<f32>,
}

fn page_lines(page: &Page, bounds: Rect) -> Vec<Line> {
    let Ok(text) = page.to_text_page(TextPageFlags::empty()) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for block in text.blocks() {
        for line in block.lines() {
            let area = line.bounds();
            let fraction = (area.y0 - bounds.y0) / bounds.height();
            if !(0.065..0.95).contains(&fraction) {
                continue;
            }
            let mut label: String = line.chars().filter_map(|c| c.char()).collect();
            label.make_ascii_lowercase();
            let lower = label.trim();
            if lower.is_empty() {
                continue;
            }
            let answer_x = label.find("answer:").and_then(|start| {
                let skip = label[..start + "answer:".len()].chars().count();
                line.chars()
                    .filter(|c| c.char().is_some())
                    .skip(skip)
                    .find(|c| c.char().is_some_and(|ch| !ch.is_whitespace()))
                    .map(|c| c.quad().ul.x)
            });
            lines.push(Line {
                area,
                text: if lower.len() == label.len() {
                    label
                } else {
                    lower.to_owned()
                },
                answer_x,
            });
        }
    }
    lines.sort_by(|a, b| a.area.y0.total_cmp(&b.area.y0));
    lines
}

fn heading(line: &Line) -> Option<Heading> {
    let answers = answer_heading(&line.text);
    (answers || next_heading(&line.text)).then_some(Heading {
        area: line.area,
        answers,
    })
}

fn question_label(label: &str) -> Option<u32> {
    label
        .strip_prefix("question ")?
        .split_once(':')?
        .0
        .parse()
        .ok()
}

fn entry_number(text: &str) -> Option<u32> {
    let (digits, rest) = text.split_once(['.', ')'])?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    digits
        .bytes()
        .all(|c| c.is_ascii_digit())
        .then(|| digits.parse().ok())
        .flatten()
}

/* A plain Answers heading needs corroboration: at least two successive entries
 * in one column. Stop at the first unrelated paragraph, including a footer. */
fn numbered_key(lines: &[Line]) -> Option<Vec<Answer>> {
    let start = lines
        .iter()
        .position(|l| l.text.trim_end_matches(':') == "answers")?
        + 1;
    let first = lines.get(start)?;
    let mut items: Vec<Answer> = Vec::new();
    let mut expected = entry_number(&first.text)?;
    for line in &lines[start..] {
        let indent = line.area.x0 - first.area.x0;
        if let Some(n) = entry_number(&line.text) {
            if n != expected || indent.abs() > first.area.height() {
                break;
            }
            items.push(Answer {
                area: line.area,
                number: Some(n),
            });
            expected = n.saturating_add(1);
        } else if let Some(last) = items.last_mut() {
            if indent <= 1.0
                || line.area.y0 - last.area.y1 > first.area.height()
                || heading(line).is_some()
            {
                break;
            }
            last.area = last.area.union(&line.area);
        }
    }
    (items.len() >= 2).then_some(items)
}

/* Match a pair of column headings, then only the answer cell on each row.
 * Sorting by height alone doesn't order columns printed on the same baseline. */
fn table_answers(lines: &[Line]) -> Vec<Answer> {
    let mut items = Vec::new();
    if !lines.iter().any(|l| l.text == "correct answer") {
        return items;
    }
    let mut columns: Option<(Rect, Rect)> = None;
    let mut rest = lines;
    while let Some(first) = rest.first() {
        let end = rest
            .partition_point(|l| l.area.y0 <= first.area.y0 + first.area.height() * 0.3);
        let (row, next) = rest.split_at(end.max(1));
        rest = next;
        if let Some(label) = row.iter().find(|l| {
            matches!(
                l.text.as_str(),
                "question #" | "question" | "question number"
            )
        }) {
            columns = row
                .iter()
                .find(|l| l.text == "correct answer" && l.area.x0 > label.area.x1)
                .map(|answer| (label.area, answer.area));
            continue;
        }
        let Some((question, answer)) = columns else {
            continue;
        };
        let in_column = |cell: &Line, header: Rect| {
            let x = (cell.area.x0 + cell.area.x1) * 0.5;
            x >= header.x0 - 1.0 && x <= header.x1 + 1.0
        };
        let number = row
            .iter()
            .filter(|l| in_column(l, question))
            .find_map(|l| l.text.parse::<u32>().ok());
        let choice = row
            .iter()
            .find(|l| in_column(l, answer) && matches!(l.text.as_bytes(), [b'a'..=b'z']));
        match (number, choice) {
            (Some(n), Some(cell)) => items.push(Answer {
                area: cell.area,
                number: Some(n),
            }),
            _ if row.iter().any(|l| l.area.x0 <= answer.x1) => columns = None,
            _ => (),
        }
    }
    items
}

fn sheet_title(lines: &[Line]) -> bool {
    lines.first().is_some_and(|line| {
        let title = line.text.trim_end_matches(':');
        title == "answers" || title.ends_with(" answers") || answer_heading(title)
    })
}

/* A printed Answers section with Exercise N groups, or a titled answer sheet
 * with Question N: groups. Use positions rather than trying to decode fractions.
 * A superscript can begin above the label on the very same baseline. */
fn grouped_answers(page: &Page, lines: &[Line], sheet: bool) -> Option<Vec<Answer>> {
    if !sheet
        && !lines
            .iter()
            .any(|l| l.text.trim_end_matches(':') == "answers")
    {
        return None;
    }
    let mut in_key = sheet;
    let mut starts = Vec::new();
    for line in lines {
        if line.text.trim_end_matches(':') == "answers" {
            in_key = true;
            continue;
        }
        if !in_key {
            continue;
        }
        let number = if sheet {
            question_label(&line.text)
        } else {
            line.text
                .strip_prefix("exercise ")
                .and_then(|s| s.trim_end_matches(':').parse().ok())
        };
        if number.is_some()
            || matches!(line.text.as_str(), "apply" | "workout")
            || next_heading(&line.text)
        {
            starts.push((line.area, number));
            if next_heading(&line.text) {
                in_key = false;
            }
        }
    }
    if !starts.iter().any(|(_, n)| n.is_some()) {
        return None;
    }
    let mut pieces: Vec<_> = lines.iter().map(|l| l.area).collect();
    if sheet {
        if let Ok(text) = page.to_text_page(TextPageFlags::PRESERVE_IMAGES) {
            pieces.extend(
                text.blocks()
                    .filter(|b| b.r#type() == TextBlockType::Image)
                    .map(|b| b.bounds()),
            );
            pieces.sort_by(|a, b| a.y0.total_cmp(&b.y0));
        }
    }
    let mut groups: Vec<_> = starts.iter().map(|(area, _)| *area).collect();
    for area in pieces {
        let middle = (area.y0 + area.y1) * 0.5;
        let Some(i) = starts
            .partition_point(|(r, _)| r.y0 <= middle)
            .checked_sub(1)
        else {
            continue;
        };
        if starts[i].1.is_some() && area.y0 - groups[i].y1 <= 4.0 * starts[i].0.height() {
            groups[i] = groups[i].union(&area);
        }
    }
    Some(
        starts
            .into_iter()
            .zip(groups)
            .filter_map(|((_, number), area)| {
                number.map(|n| Answer {
                    area,
                    number: Some(n),
                })
            })
            .collect(),
    )
}

fn read_page(lines: &[Line]) -> PageText {
    let mut result = PageText::default();
    let mut practice = false;
    let mut example = false;
    let mut solution: Option<Rect> = None;
    for line in lines {
        let area = line.area;
        let lower = line.text.as_str();
        let number = entry_number(lower);
        result.lines.push((area, number));
        let section = heading(line);
        result.headings.extend(section);
        let prompt = ["exercise ", "problem ", "question ", "try it "]
            .iter()
            .any(|prefix| lower.starts_with(prefix));
        let part = matches!(lower.as_bytes(), [b'(', b'a'..=b'z', b')', b' ', ..]);
        let teaching = lower == "example"
            || lower.starts_with("example ")
            || lower.starts_with("example:");
        let solution_label = matches!(
            lower.split_whitespace().next(),
            Some("solution." | "solution:")
        ) || lower == "solution";
        if let Some(r) = solution {
            if !prompt
                && !part
                && !teaching
                && section.is_none()
                && number.is_none()
                && !solution_label
                && !lower.starts_with("answer:")
                && area.y0 - r.y1 < 4.0 * area.height()
            {
                solution = Some(r.union(&area));
                continue;
            }
            result.inline.push(Answer {
                area: r,
                number: None,
            });
            solution = None;
        }
        if teaching || section.is_some() {
            example = teaching;
            practice = false;
        } else if prompt {
            example = false;
            practice = true;
        } else if (part || number.is_some()) && !example {
            practice = true;
        }
        if practice && solution_label {
            solution = Some(area);
            practice = false;
            continue;
        }
        let inline = prompt && lower.contains(" answer:");
        if practice && (lower.starts_with("answer:") || inline) {
            /* Only the text after the label, with a little room around the glyphs. */
            if let Some(x) = line.answer_x {
                result.inline.push(Answer {
                    area: Rect {
                        x0: x - 1.0,
                        ..area
                    },
                    number: None,
                });
            }
            practice = false;
        }
    }
    if let Some(area) = solution {
        result.inline.push(Answer { area, number: None });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::pdf;

    #[test]
    fn numbered_key_keeps_questions_and_footer_visible() {
        let doc = document("BT /F1 12 Tf 30 350 Td 24 TL (1. Write a sentence.) Tj T* (Answers) Tj T* (1. First sentence.) Tj T* (2. Second sentence.) Tj T* (End of worksheet) Tj ET");
        let page = doc.load_page(0).unwrap();
        let mut detector = AnswerPages::default();
        let masks = detector.masks(0, &page, &doc);
        assert_eq!(masks.len(), 2);
        assert!(masks[0].area.y0 > page.search("Answers", 1).unwrap()[0].ll.y);
        assert!(masks[1].area.y1 < page.search("End of worksheet", 1).unwrap()[0].ul.y);
    }

    #[test]
    fn answer_table_only_folds_the_choice() {
        let doc = document("BT /F1 12 Tf 30 330 Td (Question #) Tj 110 0 Td (Correct Answer) Tj -100 -24 Td (2) Tj 120 0 Td (D) Tj 80 0 Td (Vocabulary) Tj ET");
        let page = doc.load_page(0).unwrap();
        let mut detector = AnswerPages::default();
        let masks = detector.masks(0, &page, &doc);
        assert_eq!(masks.len(), 1);
        assert_eq!(masks[0].number, Some(2));
        assert!(masks[0].area.contains(163.0, 90.0));
        assert!(masks[0].area.x1 < page.search("Vocabulary", 1).unwrap()[0].ul.x);
    }

    #[test]
    fn worked_solutions_stop_before_the_next_prompt() {
        let doc = document("BT /F1 12 Tf 30 350 Td 20 TL (Problem 1. Count.) Tj T* (Solution. Four ways.) Tj T* (A second line.) Tj T* (Problem 2. Explain.) Tj T* (Solution: Five.) Tj T* (Example: teaching) Tj T* (Solution. Keep visible.) Tj ET");
        let page = doc.load_page(0).unwrap();
        let mut detector = AnswerPages::default();
        let masks = detector.masks(0, &page, &doc);
        assert_eq!(masks.len(), 2);
        let y = |word| page.search(word, 1).unwrap()[0].ul.y;
        assert!(masks[0].area.y1 > y("second line"));
        assert!(masks[0].area.y1 < y("Problem 2"));
        assert!(masks[1].area.y1 < y("Example"));
    }

    #[test]
    fn group_labels_need_a_key_or_sheet_title() {
        for (title, label, count) in [
            ("Answers", "Exercise 1", 1),
            ("Algebra Answers", "Question 1:", 1),
            ("Algebra Practice", "Question 1:", 0),
        ] {
            let doc = document(&format!("BT /F1 12 Tf 30 350 Td 20 TL ({title}) Tj T* ({label}) Tj T* (Some text.) Tj T* (Chapter review) Tj ET"));
            let page = doc.load_page(0).unwrap();
            let mut detector = AnswerPages::default();
            let masks = detector.masks(0, &page, &doc);
            assert_eq!(masks.len(), count);
            if let Some(mask) = masks.first() {
                assert_eq!(mask.number, Some(1));
                assert!(mask.area.y1 < page.search("Chapter review", 1).unwrap()[0].ul.y);
            }
        }
    }

    fn document(text: &str) -> Document {
        let content =
            format!("<< /Length {} >>\nstream\n{}\nendstream", text.len(), text);
        let bytes = pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] \
                /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            &content,
        ]);
        Document::from_bytes(&bytes, "pdf").unwrap()
    }

    #[test]
    fn numbered_answers_stop_at_the_next_question_section() {
        let doc = document(concat!(
            "BT /F1 12 Tf 30 350 Td 24 TL (Chapter summary) Tj T* ",
            "(Answers to exercises) Tj T* (9. First solution) Tj T* ",
            "(continued on this line.) Tj T* (10. Second solution) Tj T* ",
            "(Practice Programs) Tj T* (1. Write a program.) Tj ET"
        ));
        let page = doc.load_page(0).unwrap();
        let mut answers = AnswerPages::default();
        let masks = answers.masks(0, &page, &doc);
        assert_eq!(masks.len(), 2);
        assert_eq!((masks[0].number, masks[1].number), (Some(9), Some(10)));
        let y = |word| page.search(word, 1).unwrap()[0].ul.y;
        assert!(masks[0].area.y0 > y("Answers to exercises"));
        assert!(masks[0].area.y1 > y("continued"));
        assert!(masks[0].area.y1 < masks[1].area.y0);
        assert!(masks[1].area.y1 < y("Practice Programs"));
    }

    #[test]
    fn an_inline_answer_leaves_the_prompt_and_example_visible() {
        let doc = document(concat!(
            "BT /F1 12 Tf 30 300 Td 24 TL ",
            "(Example: printing an integer) Tj T* (Answer: sample output) Tj T* ",
            "(Exercise 1. What prints? Answer: secret output) Tj T* ",
            "(Exercise 2. What prints next?) Tj ET",
        ));
        let page = doc.load_page(0).unwrap();
        let mut answers = AnswerPages::default();
        let masks = answers.masks(0, &page, &doc);
        assert_eq!(masks.len(), 1);
        let text_left = |word| page.search(word, 1).unwrap()[0].ul;
        assert!(masks[0].area.x0 > text_left("What prints?").x);
        assert!(masks[0].area.x0 <= text_left("secret output").x);
        assert!(masks[0].area.y0 > text_left("sample output").y);
        assert!(masks[0].area.y1 < text_left("What prints next?").y);
    }
}
