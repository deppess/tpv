/* Spots where a PDF explicitly gives the answers to exercises. */

use std::collections::HashMap;

use mupdf::{text_page::TextPageFlags, Document, Page, Rect};

use crate::outline::OutlineEntry;

#[derive(Clone, Copy, Debug)]
struct Heading {
    area: Rect,
    answers: bool,
}

#[derive(Default)]
pub struct AnswerPages {
    sections: Vec<((usize, f32), (usize, f32))>,
    headings: HashMap<usize, Vec<Heading>>,
    masks: HashMap<usize, Vec<Rect>>,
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

    pub fn masks(&mut self, index: usize, page: &Page, document: &Document) -> &[Rect] {
        if !self.masks.contains_key(&index) {
            let masks = self.find(index, page, document);
            self.masks.insert(index, masks);
        }
        &self.masks[&index]
    }

    fn find(&mut self, index: usize, page: &Page, document: &Document) -> Vec<Rect> {
        let Ok(bounds) = page.bounds() else {
            return Vec::new();
        };
        let (headings, mut masks, numbered, body) = read_page(page, bounds);
        self.headings.insert(index, headings.clone());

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
            add_section(&mut masks, body.unwrap_or(bounds), top, bottom);
            return masks;
        }

        /* Some books have no bookmarks. Look a few pages either way for a pair
         * of printed headings; the first numbered line also identifies a continuation. */
        const NEARBY: usize = 3;
        if numbered || headings.iter().any(|h| h.answers) {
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
                    .min(document.page_count().unwrap_or(0).max(0) as usize);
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
                            add_section(&mut masks, body.unwrap_or(bounds), top, bottom);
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
                .and_then(|page| Some(read_page(&page, page.bounds().ok()?).0))
                .unwrap_or_default()
        })
    }
}

fn add_section(masks: &mut Vec<Rect>, bounds: Rect, top: f32, bottom: f32) {
    let top = top.max(bounds.y0);
    let bottom = bottom.min(bounds.y1);
    if bottom > top {
        masks.retain(|r| r.y0 < top || r.y1 > bottom);
        masks.push(Rect {
            y0: top,
            y1: bottom,
            ..bounds
        });
    }
}

fn read_page(page: &Page, bounds: Rect) -> (Vec<Heading>, Vec<Rect>, bool, Option<Rect>) {
    let Ok(text) = page.to_text_page(TextPageFlags::empty()) else {
        return (Vec::new(), Vec::new(), false, None);
    };
    let mut lines = Vec::new();
    for block in text.blocks() {
        for line in block.lines() {
            let label: String = line.chars().filter_map(|c| c.char()).collect();
            let lower = label.to_ascii_lowercase();
            let answer_x = lower.find("answer:").and_then(|start| {
                let skip = label[..start + "answer:".len()].chars().count();
                line.chars()
                    .filter(|c| c.char().is_some())
                    .skip(skip)
                    .find(|c| c.char().is_some_and(|ch| !ch.is_whitespace()))
                    .map(|c| c.quad().ul.x)
            });
            lines.push((line.bounds(), lower, answer_x));
        }
    }
    lines.sort_by(|a, b| a.0.y0.total_cmp(&b.0.y0));
    let mut headings = Vec::new();
    let mut masks = Vec::new();
    let mut first_body = None;
    let mut practice = false;
    let mut body: Option<Rect> = None;
    for (area, label, answer_x) in lines {
        let lower = label.trim();
        /* Running heads and footers can repeat a section name on every page. */
        let fraction = (area.y0 - bounds.y0) / bounds.height();
        if lower.is_empty() || !(0.065..0.95).contains(&fraction) {
            continue;
        }
        let body = body.get_or_insert(Rect {
            y0: area.y0,
            y1: area.y1,
            ..bounds
        });
        body.y1 = body.y1.max(area.y1);
        first_body.get_or_insert_with(|| {
            lower
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .starts_with(". ")
                && lower.starts_with(|c: char| c.is_ascii_digit())
        });
        if answer_heading(lower) || next_heading(lower) {
            headings.push(Heading {
                area,
                answers: answer_heading(lower),
            });
        }
        let prompt = ["exercise ", "problem ", "question ", "try it "]
            .iter()
            .any(|prefix| lower.starts_with(prefix));
        if lower.starts_with("example ")
            || lower.starts_with("example:")
            || next_heading(lower)
        {
            practice = false;
        } else if prompt && !answer_heading(lower) {
            practice = true;
        }
        let inline = prompt && lower.contains(" answer:");
        if practice && (lower.starts_with("answer:") || inline) {
            /* Only the text after the label, with a little room around the glyphs. */
            if let Some(x) = answer_x {
                masks.push(Rect {
                    x0: x - 1.0,
                    ..area
                });
            }
            practice = false;
        }
    }
    (headings, masks, first_body.unwrap_or(false), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::pdf;

    #[test]
    fn an_inline_answer_leaves_the_prompt_and_example_visible() {
        let text = concat!(
            "BT /F1 12 Tf 30 300 Td 24 TL ",
            "(Example: printing an integer) Tj T* (Answer: sample output) Tj T* ",
            "(Exercise 1. What prints? Answer: secret output) Tj T* ",
            "(Exercise 2. What prints next?) Tj ET",
        );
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
        let doc = Document::from_bytes(&bytes, "pdf").unwrap();
        let page = doc.load_page(0).unwrap();
        let mut answers = AnswerPages::default();
        let masks = answers.masks(0, &page, &doc);
        assert_eq!(masks.len(), 1);
        let text_left = |word| page.search(word, 1).unwrap()[0].ul;
        assert!(masks[0].x0 > text_left("What prints?").x);
        assert!(masks[0].x0 <= text_left("secret output").x);
        assert!(masks[0].y0 > text_left("sample output").y);
        assert!(masks[0].y1 < text_left("What prints next?").y);
    }
}
