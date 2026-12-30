//! A small module, only for tests. It is not in the list: the tests add it,
//! and the core does not know it.

use crate::app::App;
use crate::core::tests::{NOWHERE, setup};
use crate::core::{Core, PAGE_QUEUE, Top};
use crate::lock::{Level, Lock};
use crate::module::{Later, Module, Running};
use crate::modules::MODULES;
use crate::wire::{Answer, unpack};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub static MODULE: Module = Module {
    name: "example",
    commands: &["count"],
    hears: &["example"],
    questions: &[("count", "Let the agent count?")],
    session: |_| Map::from_iter([("example".into(), json!(true))]),
    script: "// for the page",
    style: "/* for the page */",
    frame: "// for the frame",
    start: |core| {
        let count = Lock::new(Level::Module, 0);
        Arc::new(Example { core, count })
    },
    ..Module::NONE
};

struct Example {
    core: Arc<Core>,
    count: Lock<u32>,
}

impl Example {
    fn tell(&self, count: u32) {
        self.core
            .page
            .tell(json!({"t": "example", "count": count}), &[]);
    }
}

impl Running for Example {
    fn attach(&self) {
        self.tell(*self.count.lock());
    }

    fn hear(self: Arc<Self>, _message: Value) {
        let mut count = self.count.lock();
        *count += 1;
        self.tell(*count);
        let module = self.clone();
        self.core.state().items.show_view("example", module);
    }

    fn answer(self: Arc<Self>, _request: Value, _body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            match self.core.may("count", until).await {
                Ok(()) => Answer::new(0, self.count.lock().to_string()),
                Err(no) => no,
            }
        })
    }

    fn look(self: Arc<Self>, _all: bool) -> Later<String> {
        Box::pin(async move { format!("On top: a counter at {}.", *self.count.lock()) })
    }

    fn busy(&self) -> Vec<&'static str> {
        if *self.count.lock() > 1 {
            vec!["Example"]
        } else {
            vec![]
        }
    }
}

struct Page {
    app: Arc<App>,
    id: u64,
    from: mpsc::Receiver<Vec<u8>>,
}

impl Page {
    fn connect(app: &Arc<App>) -> Self {
        let (to, from) = mpsc::channel(PAGE_QUEUE);
        let id = app.attach(to, Arc::default());
        let app = app.clone();
        Page { app, id, from }
    }

    fn say(&self, message: Value) {
        self.app.hear(self.id, message);
    }

    /// The last message of a type, of all that have come until now.
    fn last(&mut self, t: &str) -> Option<Value> {
        let mut last = None;
        while let Ok(message) = self.from.try_recv() {
            let head: Value = serde_json::from_slice(unpack(&message).unwrap().0).unwrap();
            if head["t"] == t {
                last = Some(head);
            }
        }
        last
    }
}

fn app() -> Arc<App> {
    let modules = [MODULES, &[&MODULE]].concat();
    App::new(setup(), None, Path::new(NOWHERE), modules)
}

async fn ask(app: &App, request: Value) -> String {
    app.answer(request, vec![]).await.text
}

#[tokio::test]
async fn it_hears_and_tells_and_keeps_its_state() {
    let app = app();
    let mut page = Page::connect(&app);
    assert_eq!(page.last("session").unwrap()["example"], true);
    page.say(json!({"t": "other"}));
    page.say(json!({"t": "example"}));
    assert_eq!(page.last("example").unwrap()["count"], 1);
    assert!(app.busy().is_empty());
    page.say(json!({"t": "example"}));
    assert_eq!(app.busy(), ["Example"]);
    // A page that takes over gets all of it, and the old one is not heard.
    let mut next = Page::connect(&app);
    page.say(json!({"t": "example"}));
    assert_eq!(next.last("example").unwrap()["count"], 2);
}

#[tokio::test]
async fn its_command_needs_a_yes() {
    let app = app();
    let mut page = Page::connect(&app);
    let asked = tokio::spawn({
        let app = app.clone();
        async move { ask(&app, json!({"cmd": "count"})).await }
    });
    let question = loop {
        if let Some(question) = page.last("ask") {
            break question;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(question["text"], "Let the agent count?");
    page.say(json!({"t": "answer", "what": "count", "allow": true}));
    assert_eq!(asked.await.unwrap(), "0");
}

#[tokio::test]
async fn its_view_is_on_top_until_an_item_comes() {
    let app = app();
    let mut page = Page::connect(&app);
    assert_eq!(page.last("top").unwrap()["view"], Value::Null);
    page.say(json!({"t": "example"}));
    assert_eq!(page.last("top").unwrap()["view"], "example");
    let look = ask(&app, json!({"cmd": "look"})).await;
    assert_eq!(look, "Nobody is watching now.\nOn top: a counter at 1.");
    // Also for the next page.
    let mut page = Page::connect(&app);
    assert_eq!(page.last("top").unwrap()["view"], "example");
    app.detach(page.id);

    let part = json!({"name": "a", "kind": "text", "len": 0});
    ask(&app, json!({"cmd": "show", "title": "a", "parts": [part]})).await;
    let mut page = Page::connect(&app);
    assert_eq!(page.last("top").unwrap()["view"], Value::Null);
    app.detach(page.id);
    let look = ask(&app, json!({"cmd": "look"})).await;
    assert!(look.contains("On top: a, "), "{look}");
}

#[tokio::test]
async fn a_view_that_is_hidden_uncovers_the_item() {
    let core = Core::new(setup(), None, Path::new(NOWHERE), vec![&MODULE]);
    let items = &mut core.state().items;
    let id = items.add("a", false, vec![], vec![]);
    items.show(id);
    items.show_view("example", Arc::new(()));
    items.hide_view("other");
    assert!(matches!(items.top(), Top::View(_)));
    items.hide_view("example");
    assert!(matches!(items.top(), Top::Item));
    assert_eq!(items.current(), Some(id));
}
