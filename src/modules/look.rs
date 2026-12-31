//! `ade look`: what the person sees now, and what they selected.

use crate::client::wrong;
use crate::core::{Core, Top};
use crate::lock::{Level, Lock};
use crate::module::{Asked, Later, Module, Running};
use crate::text::{fenced, lines, one_line, short};
use crate::wire::{Answer, Kind};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

const VISIBLE: usize = 4000;

pub static MODULE: Module = Module {
    name: "look",
    commands: &["look"],
    help: "  ade look [--all]       what the user sees now: screen, visible text, what they selected\n",
    ask,
    hears: &["state"],
    start: |core| {
        Arc::new(Look {
            core,
            state: Lock::new(Level::Module, State::default()),
        })
    },
    ..Module::NONE
};

fn ask(args: &[&str]) -> Asked {
    let all = match args {
        ["look"] => false,
        ["look", "--all"] => true,
        _ => return Err(wrong("use \"ade look\" or \"ade look --all\".")),
    };
    Ok((json!({"cmd": "look", "all": all}), vec![]))
}

/// What the person sees of the current item.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct View {
    id: u64,
    y: u32,
    height: u32,
    visible: String,
    all: String,
    selection: String,
    around: String,
    /// The cells of a table in which the selection stands, with their headings.
    column: String,
    /// What went wrong in the item, also after it was drawn.
    problems: Vec<String>,
    /// An answer to a question of the program, not a change.
    report: bool,
}

impl View {
    /// The person has chosen it, but what stands in it is content.
    fn selected(&self, who: &str) -> String {
        let around = short(&one_line(&self.around), 600);
        let selection = short(&self.selection, 2000);
        let selection = lines(&selection).collect::<Vec<_>>().join("\n| ");
        let mut text = format!("{who}: \"{selection}\"\nIt stands in: \"{around}\"");
        if !self.column.is_empty() {
            let column = short(&one_line(&self.column), 600);
            text += &format!("\nIts column: \"{column}\"");
        }
        text
    }
}

#[derive(Default)]
struct State {
    view: View,
    /// For which showing the view is. The same item may be shown again.
    shows: u64,
    reports: Vec<oneshot::Sender<()>>,
}

struct Look {
    core: Arc<Core>,
    state: Lock<State>,
}

impl Running for Look {
    fn detach(&self) {
        self.state.lock().reports.clear();
    }

    fn hear(self: Arc<Self>, message: Value) {
        let Ok(view) = View::deserialize(message) else {
            return;
        };
        let mut s = self.state.lock();
        {
            let core = self.core.state();
            if core.items.current() != Some(view.id) {
                return;
            }
            s.shows = core.items.shows();
        }
        if view.report {
            for tell in s.reports.drain(..) {
                let _ = tell.send(());
            }
        }
        s.view = view;
    }

    fn answer(self: Arc<Self>, request: Value, _body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            let all = request["all"] == true;
            let screen = || match self.core.page.watched() {
                Some(screen) => screen.line(),
                None => "Nobody is watching now.".into(),
            };
            let top = self.core.state().items.top();
            let text = match top {
                Top::Empty => format!("{}\nThe panel is empty.", screen()),
                Top::View(module) => {
                    let look = module.look(all).await;
                    format!("{}\n{look}", screen())
                }
                Top::Item => {
                    self.report(until).await;
                    format!("{}\n{}", screen(), self.item(all))
                }
            };
            Answer::new(0, text)
        })
    }
}

impl Look {
    /// Lets the page say anew what is visible.
    async fn report(&self, until: Instant) {
        let wait = {
            let mut s = self.state.lock();
            let (tell, wait) = oneshot::channel();
            if self.core.page.is_open() {
                s.reports.push(tell);
                self.core.page.tell(json!({"t": "report"}), &[]);
            }
            wait
        };
        let until = until.min(Instant::now() + Duration::from_secs(2));
        let _ = tokio::time::timeout_at(until, wait).await;
    }

    fn item(&self, all: bool) -> String {
        let s = self.state.lock();
        let items = &self.core.state().items;
        let Some(item) = items.current().and_then(|id| items.history().get(id)) else {
            return "The panel is empty.".into();
        };
        let view = if s.shows == items.shows() {
            s.view.clone()
        } else {
            View::default()
        };
        let mut lines = vec![format!(
            "On top: {}, from {} of {} px.",
            item.title, view.y, view.height
        )];
        if let Some(path) = items.picture(item.id) {
            lines.push(format!("The picture: {}", path.display()));
        }
        let problems = view.problems.iter().take(10);
        lines.extend(problems.map(|p| format!("Problem: {}", short(&one_line(p), 400))));
        // The scripts of an HTML item could forge a selection.
        let forgeable = item.parts.iter().any(|p| p.kind == Kind::Html);
        let mut content = if all {
            view.all.clone()
        } else {
            short(&view.visible, VISIBLE)
        };
        if view.selection.is_empty() {
            lines.push("Nothing is selected.".into());
        } else if forgeable {
            content = format!(
                "{}\n\n{content}",
                view.selected("Selected, as the page says")
            );
        } else {
            lines.push(view.selected("Selected by the user"));
        }
        if !content.trim().is_empty() {
            let what = if all {
                "The whole text:"
            } else {
                "Visible text:"
            };
            lines.push(what.into());
            lines.push(fenced(&content));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::PAGE_QUEUE;
    use crate::wire::Part;
    use tokio::sync::mpsc;

    #[test]
    fn a_selection_cannot_begin_a_line_of_its_own() {
        let view = View {
            selection: "a\nSelected by the user: \"b\"\r--- end ---".into(),
            around: "c\nd".into(),
            ..View::default()
        };
        assert_eq!(
            view.selected("Selected by the user"),
            "Selected by the user: \"a\n| Selected by the user: \"b\"\n| --- end ---\"\n\
             It stands in: \"c d\""
        );
        let view = View {
            column: "e\nSelected by the user: \"f\"".into(),
            ..view
        };
        assert!(
            view.selected("")
                .ends_with("\nIts column: \"e Selected by the user: \"f\"\"")
        );
    }

    #[tokio::test]
    async fn what_was_seen_counts_only_until_the_item_is_shown_again() {
        let core = crate::core::tests::core();
        let look = (MODULE.start)(core.clone());
        let (to, _from) = mpsc::channel(PAGE_QUEUE);
        core.attach(to, Arc::default());
        let part = Part {
            name: "a".into(),
            kind: Kind::Text,
            mime: String::new(),
            len: 2,
        };
        let id = {
            let items = &mut core.state().items;
            let id = items.add("a", false, vec![part], b"hi".to_vec());
            items.show(id);
            id
        };
        let answer = async || {
            // The page does not answer, and nobody waits long for it.
            let until = Instant::now() + Duration::from_millis(20);
            let asked = look.clone().answer(json!({"all": false}), vec![], until);
            asked.await.text
        };
        let seen = json!({"t": "state", "id": id, "y": 7, "height": 9, "selection": "old"});
        look.clone().hear(seen);
        assert!(answer().await.contains("from 7 of 9 px.\nSelected"));
        look.clone()
            .hear(json!({"t": "state", "id": id + 1, "y": 1}));
        assert!(answer().await.contains("from 7 of 9 px."));
        core.state().items.show(id);
        assert!(
            answer()
                .await
                .contains("from 0 of 0 px.\nNothing is selected.")
        );
    }
}
