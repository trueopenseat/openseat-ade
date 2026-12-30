//! One session: the core, the modules, and who gets which command or message.

use crate::core::{Core, Setup};
use crate::lock::{Level, Lock};
use crate::module::{Module, Running};
use crate::term::end;
use crate::wire::Answer;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};

/// `ade` waits 40 seconds for an answer. It has to be ready before.
const ANSWERS: Duration = Duration::from_secs(36);

pub struct App {
    core: Arc<Core>,
    modules: Vec<(&'static Module, Arc<dyn Running>)>,
    /// Held while a page connects, leaves or is heard, so that an old page
    /// and a new one never mix.
    turn: Lock<Turn>,
}

#[derive(Default)]
struct Turn {
    pages: u64,
    /// The page that is heard.
    page: Option<u64>,
}

impl App {
    pub fn new(
        setup: Setup,
        agent: Option<String>,
        history: &Path,
        modules: Vec<&'static Module>,
    ) -> Arc<Self> {
        let core = Core::new(setup, agent, history, modules.clone());
        let modules = modules.into_iter().map(|m| (m, (m.start)(core.clone())));
        Arc::new(App {
            modules: modules.collect(),
            core,
            turn: Lock::new(Level::Turn, Turn::default()),
        })
    }

    pub fn modules(&self) -> impl Iterator<Item = &'static Module> {
        self.modules.iter().map(|(m, _)| *m)
    }

    fn running(&self) -> impl Iterator<Item = &Arc<dyn Running>> {
        self.modules.iter().map(|(_, r)| r)
    }

    /// A page has shown the key. It takes over from the one before.
    pub fn attach(&self, to: mpsc::Sender<Vec<u8>>, slow: Arc<Notify>) -> u64 {
        let mut turn = self.turn.lock();
        turn.pages += 1;
        turn.page = Some(turn.pages);
        self.core.attach(to, slow);
        for module in self.running() {
            module.attach();
        }
        self.core.attached();
        turn.pages
    }

    pub fn detach(&self, page: u64) {
        let mut turn = self.turn.lock();
        if turn.page == Some(page) {
            turn.page = None;
            self.core.detach();
            for module in self.running() {
                module.detach();
            }
        }
    }

    /// First the core, then each module that wants this type of message.
    pub fn hear(&self, page: u64, message: Value) {
        let turn = self.turn.lock();
        if turn.page != Some(page) {
            return;
        }
        self.core.hear(&message);
        let Some(t) = message["t"].as_str() else {
            return;
        };
        for (module, running) in &self.modules {
            if module.hears.contains(&t) {
                running.clone().hear(message.clone());
            }
        }
    }

    /// Answers the command `ade`.
    pub async fn answer(&self, request: Value, body: Vec<u8>) -> Answer {
        let until = tokio::time::Instant::now() + ANSWERS;
        let command = request["cmd"].as_str().unwrap_or_default();
        let mut modules = self.modules.iter();
        match modules.find(|(m, _)| m.commands.contains(&command)) {
            Some((_, running)) => running.clone().answer(request, body, until).await,
            None => Answer::new(
                1,
                format!("the request was refused: there is no command {command:?}."),
            ),
        }
    }

    /// What is at work, by title. The agent does not count.
    pub fn busy(&self) -> Vec<&'static str> {
        self.running().flat_map(|m| m.busy()).collect()
    }

    /// Whether the agent or a module works.
    pub fn at_work(&self, now: Instant) -> bool {
        self.core.at_work(now) || !self.busy().is_empty()
    }

    /// Ends the agent and all that modules have started, and waits for it.
    pub async fn close(&self) {
        let groups = self.running().flat_map(|m| m.groups());
        let ends: Vec<_> = (self.core.group().into_iter().chain(groups))
            .map(|group| tokio::spawn(end(group, Duration::from_secs(5))))
            .collect();
        for end in ends {
            let _ = end.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::PAGE_QUEUE;
    use crate::core::tests::{NOWHERE, setup};
    use crate::modules::MODULES;
    use serde_json::json;

    fn app() -> Arc<App> {
        App::new(setup(), None, Path::new(NOWHERE), MODULES.to_vec())
    }

    fn show(name: &str) -> Value {
        let part = json!({"name": name, "kind": "text", "len": 2});
        json!({"cmd": "show", "title": name, "parts": [part]})
    }

    fn list_all() -> Value {
        json!({"cmd": "list", "words": "", "all": true})
    }

    /// Lets the agent ask for earlier sessions, until the question waits.
    async fn asking(app: &Arc<App>) -> tokio::task::JoinHandle<Answer> {
        let asked = tokio::spawn({
            let app = app.clone();
            async move { app.answer(list_all(), vec![]).await }
        });
        while !app.core.asks() {
            tokio::task::yield_now().await;
        }
        asked
    }

    fn heads(from: &mut mpsc::Receiver<Vec<u8>>) -> Vec<Value> {
        let mut heads = vec![];
        while let Ok(m) = from.try_recv() {
            let (head, _) = crate::wire::unpack(&m).unwrap();
            heads.push(serde_json::from_slice(head).unwrap());
        }
        heads
    }

    #[test]
    fn names_are_unique_and_scripts_use_only_the_core() {
        let mut seen = vec!["page", "agent", "terminal", "panel", "finder", "start"];
        let core = seen.len();
        for module in MODULES {
            assert!(!seen.contains(&module.name), "{}", module.name);
            seen.push(module.name);
        }
        for module in MODULES {
            for other in &seen[core..] {
                assert!(!module.script.contains(&format!("'/{other}.js'")));
            }
        }
        let unique = |all: Vec<&str>| {
            let mut found = all.clone();
            found.sort_unstable();
            found.dedup();
            assert_eq!(found.len(), all.len(), "{all:?}");
        };
        let commands = MODULES.iter().flat_map(|m| m.commands);
        unique(commands.copied().chain(["help"]).collect());
        unique(
            MODULES
                .iter()
                .flat_map(|m| m.questions)
                .map(|q| q.0)
                .collect(),
        );
        assert!(
            MODULES
                .iter()
                .all(|m| m.questions.iter().all(|q| !q.1.is_empty()))
        );
    }

    #[tokio::test]
    async fn without_a_page_the_item_waits() {
        let app = app();
        let answer = app.answer(show("a"), b"hi".to_vec()).await;
        assert!(
            answer.text.starts_with("Nobody is watching"),
            "{}",
            answer.text
        );
        let (to, mut from) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        assert!(heads(&mut from).iter().any(|h| h["t"] == "item"));
    }

    #[tokio::test]
    async fn the_page_says_when_it_has_drawn() {
        let app = app();
        let (to, _from) = mpsc::channel(PAGE_QUEUE);
        let page = app.attach(to, Arc::default());
        app.hear(
            page,
            json!({"t": "screen", "width": 9, "height": 8, "touch": false,
                "panel_width": 7, "panel_height": 6, "visible": true}),
        );
        let shown = tokio::spawn({
            let app = app.clone();
            async move { app.answer(show("a"), b"hi".to_vec()).await }
        });
        let id = loop {
            if let Some(id) = app.core.state().items.current() {
                break id;
            }
            tokio::task::yield_now().await;
        };
        app.hear(page, json!({"t": "drawn", "id": id, "problems": ["p"]}));
        assert_eq!(
            shown.await.unwrap().text,
            "Shown with problems:\np\nScreen 9x8, mouse. Panel 7x6, visible."
        );
        // A page that leaves will draw nothing any more.
        let wait = app.core.state().items.present(id);
        app.detach(page);
        assert!(wait.await.is_err());
        let wait = app.core.state().items.present(id);
        assert!(wait.await.is_err());
    }

    #[tokio::test]
    async fn a_page_that_connects_gets_everything_in_order() {
        let app = app();
        app.answer(show("a"), b"hi".to_vec()).await;
        app.answer(json!({"cmd": "give", "name": "b"}), b"hi".to_vec())
            .await;
        let asked = asking(&app).await;
        let (to, mut from) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        let known = ["session", "files", "output", "item", "top", "ask"];
        let mut types: Vec<_> = heads(&mut from)
            .iter()
            .map(|h| h["t"].as_str().unwrap().to_string())
            .collect();
        // A new module may add its own.
        types.retain(|t| known.contains(&t.as_str()));
        assert_eq!(types, known);
        asked.abort();
    }

    #[tokio::test]
    async fn parts_must_fit() {
        let answer = app().answer(show("a"), b"too long".to_vec()).await;
        assert_eq!(answer.exit, 1);
    }

    #[tokio::test]
    async fn a_command_of_another_version_is_refused() {
        let answer = app().answer(json!({"cmd": "dance"}), vec![]).await;
        assert_eq!(answer.exit, 1);
        assert!(answer.text.contains("dance"), "{}", answer.text);
    }

    #[tokio::test]
    async fn earlier_sessions_need_a_yes() {
        for allow in [true, false] {
            let app = app();
            let (to, mut from) = mpsc::channel(PAGE_QUEUE);
            let page = app.attach(to, Arc::default());
            let asked = asking(&app).await;
            assert!(!asked.is_finished());
            // The page shows what the program says, and no question of its own.
            let question = heads(&mut from).pop().unwrap();
            assert_eq!(question["what"], "history");
            assert!(question["text"].as_str().unwrap().contains("earlier"));
            app.hear(page, json!({"t": "answer", "what": "other", "allow": true}));
            assert!(app.core.asks());
            app.hear(
                page,
                json!({"t": "answer", "what": "history", "allow": allow}),
            );
            assert_eq!(asked.await.unwrap().exit, u8::from(!allow));
            // The answer stays.
            let again = app.answer(list_all(), vec![]).await;
            assert_eq!(again.exit, u8::from(!allow));
        }
    }

    #[tokio::test]
    async fn no_wait_goes_beyond_the_time_of_ade() {
        let app = app();
        let (to, _from) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        let until = tokio::time::Instant::now() + Duration::from_millis(50);
        let waits = async {
            assert!(app.core.may("history", until).await.is_err());
            // Nothing is left for the page to draw it.
            app.core.state().items.show(0);
            let wait = app.core.state().items.present(0);
            app.core.drawn(wait, vec![], until).await;
        };
        let waited = tokio::time::timeout(Duration::from_secs(5), waits).await;
        assert!(waited.is_ok());
    }

    #[tokio::test]
    async fn an_old_page_is_not_heard() {
        let app = app();
        let (to, mut first) = mpsc::channel(PAGE_QUEUE);
        let old = app.attach(to, Arc::default());
        let (to, _second) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        let mut last = vec![];
        while let Some(m) = first.recv().await {
            last = m;
        }
        assert!(String::from_utf8_lossy(&last).contains("taken"));
        app.hear(old, json!({"t": "resize", "rows": 9, "cols": 9}));
        assert!(app.core.agent_size().is_none());
        app.detach(old);
        assert!(app.core.page.is_open());
    }
}
