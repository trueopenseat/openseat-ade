//! The terminal in which the agent runs.

use super::page::Page;
use crate::term::Term;
use serde_json::json;

#[derive(Default)]
pub(super) struct Terminal {
    pub term: Option<Term>,
    /// As the page has room for it.
    pub size: Option<(u16, u16)>,
    /// A page is new and the agent has to draw itself again.
    pub redraw: bool,
}

impl Terminal {
    /// Everything that is on it, in place of what the page has.
    pub fn tell_past(&self, page: &Page) {
        let past = self.term.as_ref().map(Term::past).unwrap_or_default();
        page.tell(json!({"t": "output", "past": true}), &past);
    }

    /// Takes the size of the page. True if `fit` has to follow a little later.
    pub fn resize(&mut self) -> bool {
        // One row less and back makes a full-screen agent draw itself again.
        let redraw = std::mem::take(&mut self.redraw);
        match (&self.term, self.size) {
            (Some(term), Some((rows, cols))) if redraw => {
                term.resize(rows - 1, cols);
                true
            }
            _ => {
                self.fit();
                false
            }
        }
    }

    pub fn fit(&self) {
        if let (Some(term), Some((rows, cols))) = (&self.term, self.size) {
            term.resize(rows, cols);
        }
    }

    pub fn input(&self, data: String) {
        if let Some(term) = &self.term {
            term.input(data);
        }
    }

    /// The letters that write a message, but do not send it: the page looks
    /// first whether it stands there.
    pub fn say(&self, page: &Page, text: &str, paste: bool) -> String {
        let text = typed(text, paste);
        page.tell(json!({"t": "typed", "text": text}), &[]);
        if paste {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text
        }
    }
}

/// Text that can be put into a terminal: without control characters, which
/// could end the paste. Without paste mode a line end would already send it.
fn typed(text: &str, paste: bool) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter_map(|c| match c {
            '\n' | '\t' if paste => Some(c),
            '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_cannot_be_ended_from_inside() {
        assert_eq!(typed("a\x1b[201~\rb\nc", true), "a[201~b\nc");
        assert_eq!(typed("a\nb", false), "a b");
    }
}
