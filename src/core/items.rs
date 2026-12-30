//! What was shown and given, and what is on top in the panel.

use super::Core;
use super::page::Page;
use crate::history::{Entry, History};
use crate::module::Running;
use crate::text::short;
use crate::wire::{Answer, Kind, Part};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// What the person has before them in the panel.
pub enum Top {
    Empty,
    Item,
    /// Something of a module, which tells itself what it looks like.
    View(Arc<dyn Running>),
}

pub struct Items {
    page: Arc<Page>,
    /// The folder of the session.
    dir: PathBuf,
    history: History,
    current: u64,
    /// Covers the current item.
    view: Option<(&'static str, Arc<dyn Running>)>,
    shows: u64,
    drawn: Option<(u64, oneshot::Sender<Vec<String>>)>,
}

impl Items {
    pub(super) fn new(page: Arc<Page>, dir: PathBuf, history: History) -> Self {
        Items {
            page,
            dir,
            history,
            current: 0,
            view: None,
            shows: 0,
            drawn: None,
        }
    }

    /// Adds something to show, or with `give` a file to download.
    pub fn add(&mut self, title: &str, give: bool, parts: Vec<Part>, body: Vec<u8>) -> u64 {
        let id = self.history.add(title, give, parts, body);
        if give {
            self.tell_files();
        }
        id
    }

    /// Shows an item for the agent, which wants to know when it is drawn: see
    /// `Core::drawn`.
    pub fn present(&mut self, id: u64) -> oneshot::Receiver<Vec<String>> {
        let (tell, wait) = oneshot::channel();
        self.drawn = self.page.is_open().then_some((id, tell));
        self.show(id);
        wait
    }

    pub fn show(&mut self, id: u64) {
        self.current = id;
        self.shows += 1;
        if self.view.take().is_some() {
            self.tell_top();
        }
        self.tell_item();
    }

    /// Puts what a module has made with `addView` in the page on top.
    #[allow(dead_code, reason = "for modules to come")]
    pub fn show_view(&mut self, name: &'static str, module: Arc<dyn Running>) {
        self.view = Some((name, module));
        self.tell_top();
    }

    /// Takes it away again, if it is on top. The item below appears.
    #[allow(dead_code, reason = "for modules to come")]
    pub fn hide_view(&mut self, name: &str) {
        if self.view.take_if(|(n, _)| *n == name).is_some() {
            self.tell_top();
        }
    }

    pub fn top(&self) -> Top {
        match (&self.view, self.current()) {
            (Some((_, module)), _) => Top::View(module.clone()),
            (None, Some(_)) => Top::Item,
            (None, None) => Top::Empty,
        }
    }

    /// The item that was shown last. A view may cover it.
    pub fn current(&self) -> Option<u64> {
        self.history.get(self.current).map(|e| e.id)
    }

    /// Grows with each showing, also of the same item.
    pub fn shows(&self) -> u64 {
        self.shows
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// Reads what other sessions in this folder have added or deleted.
    pub fn refresh(&mut self) {
        self.history.refresh();
    }

    /// Deletes an entry that another one replaces.
    pub fn remove(&mut self, id: u64) {
        self.history.remove(id);
    }

    /// Puts a picture where the agent can look at it.
    pub fn picture(&self, id: u64) -> Option<PathBuf> {
        let part = self.history.get(id)?.parts.first()?;
        let end = part
            .mime
            .strip_prefix("image/")
            .filter(|_| part.kind == Kind::Image)?;
        let end = end.split('+').next()?;
        let path = self.dir.join(format!("{id}.{end}"));
        if !path.exists() {
            super::private(&path, &self.history.body(id)?).ok()?;
        }
        Some(path)
    }

    // From the page

    /// The person deletes an entry.
    pub(super) fn forget(&mut self, id: u64) {
        self.history.remove(id);
        if self.current == id {
            self.current = 0;
            self.shows += 1;
            self.page.tell(json!({"t": "empty"}), &[]);
        } else {
            let (back, forward) = self.neighbours();
            self.page
                .tell(json!({"t": "near", "back": back, "forward": forward}), &[]);
        }
        self.tell_files();
        self.tell_history();
    }

    pub(super) fn go(&mut self, id: u64) {
        if self.history.get(id).is_some_and(|e| !e.give) {
            self.show(id);
        }
    }

    pub(super) fn get(&self, id: u64) {
        let name = self.history.get(id).filter(|e| e.give).map(|e| &e.title);
        if let (Some(name), Some(data)) = (name, self.history.body(id)) {
            self.page.tell(json!({"t": "file", "name": name}), &data);
        }
    }

    pub(super) fn drawn(&mut self, id: u64, problems: Vec<String>) {
        if let Some((_, tell)) = self.drawn.take_if(|(waiting, _)| *waiting == id) {
            let _ = tell.send(problems);
        }
    }

    /// The page is gone, so nothing will be drawn. Only after it has left:
    /// otherwise a new `present` could still wait for it.
    pub(super) fn give_up(&mut self) {
        self.drawn = None;
    }

    // To the page

    /// The files of this session, below the panel.
    pub(super) fn tell_files(&self) {
        let files = self.history.entries().iter().filter(|e| e.give && e.own);
        let files: Vec<_> = files
            .map(|e| json!({"id": e.id, "name": e.title}))
            .collect();
        self.page.tell(json!({"t": "files", "files": files}), &[]);
    }

    pub(super) fn tell_history(&self) {
        let list = self.history.entries().iter().rev();
        let list: Vec<_> = list
            .map(|e| json!({"id": e.id, "title": e.title, "give": e.give, "own": e.own}))
            .collect();
        self.page.tell(json!({"t": "history", "list": list}), &[]);
    }

    pub(super) fn tell_item(&self) {
        let id = self.current;
        let (Some(item), Some(body)) = (self.history.get(id), self.history.body(id)) else {
            return;
        };
        let (back, forward) = self.neighbours();
        self.page.tell(
            json!({"t": "item", "id": id, "title": item.title, "parts": item.parts,
                "back": back, "forward": forward}),
            &body,
        );
    }

    pub(super) fn tell_top(&self) {
        let view = self.view.as_ref().map(|(name, _)| name);
        self.page.tell(json!({"t": "top", "view": view}), &[]);
    }

    fn neighbours(&self) -> (Option<u64>, Option<u64>) {
        let id = |e: &Entry| e.id;
        let shown = || self.history.entries().iter().filter(|e| !e.give);
        let before = shown().rev().find(|e| e.id < self.current);
        let after = shown().find(|e| e.id > self.current);
        (before.map(id), after.map(id))
    }
}

impl Core {
    /// Waits up to 20 seconds, and not beyond `until`, for the page to draw
    /// an item, and tells how it went.
    pub async fn drawn(
        &self,
        wait: oneshot::Receiver<Vec<String>>,
        mut problems: Vec<String>,
        until: Instant,
    ) -> Answer {
        let time = Duration::from_secs(20).min(until.saturating_duration_since(Instant::now()));
        let drawn = tokio::time::timeout(time, wait).await;
        let Some(screen) = self.page.watched() else {
            let mut text =
                String::from("Nobody is watching now. It will be shown when the user comes back.");
            for p in problems {
                text += &format!("\nProblem: {p}");
            }
            return Answer::new(0, text);
        };
        match drawn {
            Ok(Ok(more)) => problems.extend(more),
            // Another item came, or the page changed.
            Ok(Err(_)) => problems.push("it was replaced before it was drawn".into()),
            Err(_) => problems.push(format!(
                "the page did not say within {} seconds that it was drawn",
                time.as_secs()
            )),
        }
        let mut text = if problems.is_empty() {
            "Shown.".to_string()
        } else {
            let list = problems.iter().take(10).map(|p| short(p, 400));
            format!(
                "Shown with problems:\n{}",
                list.collect::<Vec<_>>().join("\n")
            )
        };
        text += &format!("\n{}", screen.line());
        Answer::new(0, text)
    }
}
