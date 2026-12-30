//! A browser that the person and the agent share, and `ade browse`.
//!
//! One browser in each session, and one page that is shown. The agent reads
//! it as text, the person sees pictures of it; both can click and type.

mod chrome;
mod read;

use crate::client::wrong;
use crate::core::{Core, Page, private};
use crate::lock::{Level, Lock};
use crate::module::{Asked, Later, Module, Running};
use crate::text::fenced;
use crate::wire::Answer;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use chrome::{Browser, Failed, News, Reply};
use read::Control;
use rustix::process::Pid;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// How long a page may take to be ready.
const LOADS: Duration = Duration::from_secs(20);
const STARTS: Duration = Duration::from_secs(15);
/// How long a page may take for a single answer.
const REACTS: Duration = Duration::from_secs(8);
/// The agent keeps still for so long after the person did something.
const IN_USE: Duration = Duration::from_secs(2);

/// The order that answers a question of the page.
const ANSWERS: &str = "Page.handleJavaScriptDialog";

const NO_WEB: &str = "only http and https addresses can be opened, such as example.com. For a file, use \"ade show\".";
const NONE: &str = "no browser is open. \"ade browse URL\" opens a page.";
const ENDED: &str = "the browser ended. \"ade browse URL\" starts it again.";
const CHANGED: &str = "the page has changed. Use \"ade browse read\".";

pub static MODULE: Module = Module {
    name: "browse",
    commands: &["browse"],
    help: "  ade browse URL         open a web page in a browser that the user sees and uses too. Prints its
                         text and its controls, with numbers
  ade browse click WHAT  press a control: its number, or its exact name
  ade browse type WHAT TEXT  fill in a field, or choose in a list
  ade browse key NAME    press Enter, Tab, Escape, Up, Down, Left or Right
  ade browse read        what is there now; with --all, all of a long page
  ade browse back        the page before. \"yes\" and \"no\" answer a question of the page, \"close\" ends it
",
    ask,
    hears: &["browse", "screen"],
    questions: &[(
        "browse",
        "Let the agent use a browser? It reaches the internet and this computer's own servers, \
         also outside the limits that the agent has of its own.",
    )],
    script: include_str!("../../web/browse.js"),
    style: include_str!("../../web/browse.css"),
    start: |core| {
        let state = State {
            page: core.page.clone(),
            browser: None,
            starts: 0,
            groups: vec![],
            size: None,
            sharp: false,
            shown: false,
            used: None,
            news: false,
            notes: vec![],
            trouble: None,
        };
        Arc::new(Browse {
            core,
            state: Lock::new(Level::Module, state),
        })
    },
    ..Module::NONE
};

/// The table `browser` of the configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    command: Option<Vec<String>>,
}

impl Settings {
    pub fn check(&self) -> Result<(), String> {
        let first = self.command.as_ref().map(|c| c.first());
        match first {
            Some(None) => Err("browser: command is empty".into()),
            Some(Some(command)) if command.is_empty() => Err("browser: command is empty".into()),
            _ => Ok(()),
        }
    }

    fn found(&self) -> Option<Vec<String>> {
        let usual = [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
        ];
        self.command.clone().or_else(|| {
            let found = usual.iter().find(|c| crate::config::installed(c))?;
            Some(vec![found.to_string()])
        })
    }
}

/// What the agent wants.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Wish {
    Open { url: String },
    Read { all: bool },
    Click { what: String },
    Type { what: String, text: String },
    Key { name: String },
    Yes,
    No,
    Back,
    Close,
}

fn ask(args: &[&str]) -> Asked {
    let wish = match &args[1..] {
        ["read"] => json!({"do": "read", "all": false}),
        ["read", "--all"] => json!({"do": "read", "all": true}),
        ["click", what @ ..] if !what.is_empty() => json!({"do": "click", "what": what.join(" ")}),
        ["type", what, text @ ..] if !text.is_empty() => {
            json!({"do": "type", "what": what, "text": text.join(" ")})
        }
        ["key", name] if key(name).is_some() => json!({"do": "key", "name": name}),
        ["key", ..] => {
            return Err(wrong(
                "the keys are Enter, Tab, Escape, Up, Down, Left and Right.",
            ));
        }
        [word @ ("yes" | "no" | "back" | "close")] => json!({"do": word}),
        [url] if !["click", "type"].contains(url) => match address(url) {
            Some(url) => json!({"do": "open", "url": url}),
            None => return Err(wrong(NO_WEB)),
        },
        _ => return Err(wrong("this is no use of \"ade browse\". See \"ade help\".")),
    };
    let mut head = wish;
    head["cmd"] = "browse".into();
    Ok((head, vec![]))
}

/// A key as the browser wants to hear it.
fn key(name: &str) -> Option<Value> {
    let (name, code) = match name.to_ascii_lowercase().as_str() {
        "enter" => ("Enter", 13),
        "tab" => ("Tab", 9),
        "escape" | "esc" => ("Escape", 27),
        "backspace" => ("Backspace", 8),
        "left" | "arrowleft" => ("ArrowLeft", 37),
        "up" | "arrowup" => ("ArrowUp", 38),
        "right" | "arrowright" => ("ArrowRight", 39),
        "down" | "arrowdown" => ("ArrowDown", 40),
        _ => return None,
    };
    let text = if name == "Enter" { "\r" } else { "" };
    Some(json!({"key": name, "code": name, "windowsVirtualKeyCode": code, "text": text}))
}

/// The address to open, or None if it is not one of the web. A page or a file
/// of this computer is opened by no other way, so this is the place to refuse.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains(char::is_control) {
        return None;
    }
    let start = text.to_ascii_lowercase();
    if start.starts_with("http://") || start.starts_with("https://") {
        return Some(text.into());
    }
    let host = text.split(['/', '?', '#']).next()?;
    // Before a colon stands a scheme, if no port follows.
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        Some(_) if !host.ends_with(']') => return None,
        _ => host,
    };
    let here = name == "localhost"
        || name == "[::1]"
        || name.ends_with(".localhost")
        || name
            .parse::<Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback() || a.is_unspecified());
    if name.is_empty() || !here && !text.contains(['.', ':', '/']) {
        // One word is a mistaken command.
        return None;
    }
    let scheme = if here { "http" } else { "https" };
    Some(format!("{scheme}://{text}"))
}

/// Whether a page may stand at this address. Files and the browser's own
/// pages may not, whoever leads there.
fn of_the_web(url: &str) -> bool {
    let known = [
        "http://",
        "https://",
        "blob:http://",
        "blob:https://",
        "about:blank",
        // The browser's page about a failure
        "chrome-error:",
    ];
    known.iter().any(|start| url.starts_with(start))
}

/// What the person does in the panel.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Act {
    /// The room for the page; none while it is not on the screen.
    Size {
        width: u32,
        height: u32,
        ratio: f64,
    },
    /// Brings the browser on top again.
    Show,
    Mouse {
        /// `Pressed`, `Released` or `Moved`
        how: String,
        x: f64,
        y: f64,
        button: String,
        buttons: u8,
        clicks: u8,
        modifiers: u8,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        number: u32,
        text: String,
        modifiers: u8,
    },
    Text {
        text: String,
    },
    /// One of the choices of a list, or none.
    Choose {
        at: Option<u32>,
    },
    Go {
        url: String,
    },
    Back,
    Answer {
        yes: bool,
    },
    Close,
}

struct Browse {
    core: Arc<Core>,
    state: Lock<State>,
}

struct State {
    page: Arc<Page>,
    browser: Option<Browser>,
    starts: u64,
    /// All that still run, also one that is about to end.
    groups: Vec<Pid>,
    /// The room in the panel, when it was last on the screen.
    size: Option<(u32, u32)>,
    /// Whether the person's screen is a fine one.
    sharp: bool,
    /// Whether the view has room on the page of the person.
    shown: bool,
    /// When the person last did something in it.
    used: Option<Instant>,
    /// Whether that was after the last command of the agent.
    news: bool,
    /// What the agent hears with the next answer.
    notes: Vec<String>,
    /// Why the last browser ended by itself.
    trouble: Option<String>,
}

impl State {
    /// Tells the page all but the picture.
    fn tell(&mut self) {
        let mut head = json!({"t": "browse", "open": self.browser.is_some()});
        if let Some(tab) = self.browser.as_mut().and_then(Browser::tab) {
            head["url"] = tab.url.as_str().into();
            let question = tab.question.as_ref();
            head["question"] =
                question.map_or(Value::Null, |q| json!({"text": q.text, "choice": q.choice}));
            head["list"] = tab.list.as_ref().map_or(Value::Null, |(_, l)| l.clone());
        }
        self.page.tell(head, &[]);
    }

    /// Pictures come only while somebody can see them.
    fn cast(&mut self, anew: bool) {
        let seen = self.shown && self.page.watched().is_some_and(|s| s.visible);
        if let Some(browser) = &mut self.browser {
            browser.cast(seen, anew);
        }
    }

    fn note(&mut self, note: String) {
        if self.notes.len() < 5 && !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// The person's order to the page that is shown.
    fn order(&mut self, method: &str, params: Value) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        if let Some(session) = browser.tab().map(|t| t.session.clone()) {
            browser.order(&session, method, params);
        }
    }
}

impl Running for Browse {
    fn attach(&self) {
        let mut s = self.state.lock();
        // This page says anew what room it has.
        s.shown = false;
        s.cast(false);
        s.tell();
    }

    fn detach(&self) {
        let mut s = self.state.lock();
        s.shown = false;
        s.cast(false);
    }

    fn hear(self: Arc<Self>, message: Value) {
        let mut s = self.state.lock();
        if message["t"] == "screen" {
            s.cast(false);
        } else if let Ok(act) = Act::deserialize(message) {
            self.act(&mut s, act);
        }
    }

    fn answer(self: Arc<Self>, request: Value, _body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            match Wish::deserialize(request) {
                // Time for the answer itself
                Ok(wish) => self.fulfil(wish, until - Duration::from_secs(1)).await,
                Err(e) => Err(no(format!("the request was refused: {e}."))),
            }
            .unwrap_or_else(|answer| answer)
        })
    }

    fn look(self: Arc<Self>, all: bool) -> Later<String> {
        Box::pin(async move {
            let until = Instant::now() + REACTS;
            let picture = match self.picture(until).await {
                Some(path) => format!("The picture: {path}\n"),
                None => String::new(),
            };
            let text = match self.read(all, until).await {
                Ok(text) => text,
                Err(answer) => answer.text,
            };
            format!("On top: the browser of \"ade browse\".\n{picture}{text}")
        })
    }

    fn groups(&self) -> Vec<Pid> {
        self.state.lock().groups.clone()
    }
}

fn no(why: impl Into<String>) -> Answer {
    Answer::new(1, why)
}

/// For orders about something that may have gone.
fn or_changed(reply: Reply) -> Result<Value, Answer> {
    reply.map_err(|failed| match failed {
        Failed::Refused => no(CHANGED),
        Failed::Stopped(why) => no(why),
    })
}

// These run in the page, and `this` is an element of it.

/// Prepares a field for a text, or enters what cannot be typed.
const FILL: &str = r"function (text) {
  if (this.disabled || this.readOnly) return 'fixed'
  if (this.tagName === 'SELECT') return 'list'
  this.focus()
  if (/^(date|time|month|week|datetime-local|color|range)$/.test(this.type)) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(this, text)
    for (const t of ['input', 'change']) this.dispatchEvent(new Event(t, { bubbles: true }))
    return this.value === text ? 'done' : 'wrong'
  }
  if (this.isContentEditable) getSelection().selectAllChildren(this)
  else if (this.tagName === 'TEXTAREA' || this.tagName === 'INPUT' &&
    !/^(checkbox|radio|button|submit|reset|image|file)$/.test(this.type)) this.select()
  else return 'none'
  return 'ready'
}";

const CHOICES: &str = r"function () {
  const names = [...this.options].map(o => o.label.trim())
  return { choices: names, off: [...this.options].map(o => o.disabled), at: this.selectedIndex }
}";

const CHOOSE: &str = r"function (at) {
  if (at === this.selectedIndex) return
  this.selectedIndex = at
  for (const t of ['input', 'change']) this.dispatchEvent(new Event(t, { bubbles: true }))
}";

/// The list at a place, if one opens there.
const LIST_AT: &str = r"(x, y) => {
  let e = document.elementFromPoint(x, y)
  while (e?.shadowRoot) {
    const inner = e.shadowRoot.elementFromPoint(x, y)
    if (!inner || inner === e) break
    e = inner
  }
  e = e?.closest('select')
  return e && !e.disabled && !e.multiple && e.size < 2 ? e : null
}";

impl Browse {
    // The browser

    fn start(self: &Arc<Self>, s: &mut State, command: &[String]) -> Result<(), Answer> {
        let fail = |e: std::io::Error| no(format!("the browser did not start: {e}."));
        s.starts += 1;
        let start = s.starts;
        let name = format!("browser-{start}");
        let profile = self.core.setup.command.with_file_name(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&profile)
            .map_err(fail)?;
        let size = s.size.or_else(|| {
            let screen = s.page.screen()?;
            Some((screen.panel_width, screen.panel_height))
        });
        let size = size.filter(|(w, h)| *w > 0 && *h > 0);
        let size = size.unwrap_or((1200, 700));
        let module = self.clone();
        let started = chrome::start(command, &profile, start, size, s.sharp, move |message| {
            module.hear_browser(start, message)
        });
        let (browser, group, over) = match started {
            Ok(started) => started,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&profile);
                return Err(fail(e));
            }
        };
        s.browser = Some(browser);
        s.groups.push(group);
        s.trouble = None;
        s.notes.clear();
        s.tell();
        s.cast(false);
        let module = self.clone();
        tokio::spawn(async move {
            let why = over.await;
            let _ = tokio::fs::remove_dir_all(&profile).await;
            let mut s = module.state.lock();
            s.groups.retain(|g| *g != group);
            if s.browser.as_ref().is_some_and(|b| b.start == start) {
                s.trouble = Some(why);
                module.close(&mut s);
            }
        });
        Ok(())
    }

    /// Without its pipes the browser ends.
    fn close(&self, s: &mut State) {
        s.browser = None;
        s.tell();
        self.core.state().items.hide_view("browse");
    }

    fn show(self: &Arc<Self>) {
        let module = self.clone();
        self.core.state().items.show_view("browse", module);
    }

    fn hear_browser(self: &Arc<Self>, start: u64, message: Value) {
        let mut s = self.state.lock();
        let session = message["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let Some(browser) = s.browser.as_mut().filter(|b| b.start == start) else {
            return;
        };
        match browser.hear(message) {
            News::None => {}
            News::Changed => {
                let tab = browser.tab();
                if let Some(tab) = tab.filter(|t| !t.url.is_empty() && !of_the_web(&t.url)) {
                    tab.url = "about:blank".into();
                    let session = tab.session.clone();
                    browser.order(&session, "Page.navigate", json!({"url": "about:blank"}));
                    s.note(
                        "The page led to an address that is not of the web. That is refused."
                            .into(),
                    );
                }
                s.cast(false);
                s.tell();
            }
            News::Note(note) => s.note(note),
            News::Blind => {
                let module = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    module.state.lock().cast(false);
                });
            }
            News::Empty => self.close(&mut s),
            News::Picture(picture) => {
                let Some(data) = picture["data"].as_str() else {
                    return;
                };
                let Ok(jpeg) = BASE64_STANDARD.decode(data) else {
                    return;
                };
                let size = &picture["metadata"];
                let head = json!({"t": "browse-picture",
                    "width": size["deviceWidth"], "height": size["deviceHeight"]});
                let taken = s.page.hand(head, &jpeg);
                let module = self.clone();
                tokio::spawn(async move {
                    // The next one comes when the person has this one.
                    if taken.await.is_ok()
                        && let Some(browser) = &mut module.state.lock().browser
                        && browser.start == start
                    {
                        browser.seen(&session, &picture["sessionId"]);
                    }
                });
            }
        }
    }

    // The person

    fn act(self: &Arc<Self>, s: &mut State, act: Act) {
        let uses = match &act {
            Act::Size { .. } | Act::Show => false,
            Act::Mouse { how, .. } => how != "Moved",
            _ => true,
        };
        if uses && s.browser.is_some() {
            s.used = Some(Instant::now());
            s.news = true;
        }
        match act {
            Act::Size {
                width,
                height,
                ratio,
            } => {
                let before = s.shown;
                s.shown = width > 0 && height > 0;
                s.sharp = ratio >= 1.5;
                if s.shown {
                    let size = (width.clamp(100, 4000), height.clamp(100, 4000));
                    s.size = Some(size);
                    if let Some(browser) = &mut s.browser {
                        browser.resize(size);
                    }
                }
                s.cast(!before);
            }
            Act::Show => {
                if s.browser.is_some() {
                    self.show();
                }
            }
            Act::Mouse {
                how,
                x,
                y,
                button,
                buttons,
                clicks,
                modifiers,
            } => {
                let opens = how == "Released" && button == "left";
                s.order(
                    "Input.dispatchMouseEvent",
                    json!({"type": format!("mouse{how}"), "x": x, "y": y, "button": button,
                        "buttons": buttons, "clickCount": clicks, "modifiers": modifiers}),
                );
                if opens {
                    let module = self.clone();
                    tokio::spawn(async move { module.list_at(x, y).await });
                }
            }
            Act::Wheel { x, y, dx, dy } => s.order(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
            ),
            Act::Key {
                down,
                key,
                code,
                number,
                text,
                modifiers,
            } => {
                let how = if down { "keyDown" } else { "keyUp" };
                let text = if down { text } else { String::new() };
                s.order(
                    "Input.dispatchKeyEvent",
                    json!({"type": how, "key": key, "code": code, "text": text,
                        "windowsVirtualKeyCode": number, "modifiers": modifiers}),
                );
            }
            Act::Text { text } => s.order("Input.insertText", json!({"text": text})),
            Act::Choose { at } => self.choose(s, at),
            Act::Go { url } => match address(&url) {
                Some(url) => s.order("Page.navigate", json!({"url": url})),
                // The address of the page comes back.
                None => s.tell(),
            },
            Act::Back => {
                let module = self.clone();
                tokio::spawn(async move { module.back(Instant::now() + REACTS).await });
            }
            Act::Answer { yes } => {
                s.order(ANSWERS, json!({"accept": yes}));
            }
            Act::Close => self.close(s),
        }
    }

    /// An opened list is missing in the pictures, so the panel draws it.
    async fn list_at(&self, x: f64, y: f64) -> Result<(), Answer> {
        let until = Instant::now() + REACTS;
        let session = self.session()?;
        let code = json!({"expression": format!("({LIST_AT})({x}, {y})")});
        let found = or_changed(self.call(&session, "Runtime.evaluate", code, until).await)?;
        let Some(list) = found["result"]["objectId"].as_str() else {
            return Ok(());
        };
        let choices = self.run(&session, list, CHOICES, json!([]), until).await?;
        let mut s = self.state.lock();
        if let Some(tab) = s.browser.as_mut().and_then(Browser::tab)
            && tab.session == session
        {
            tab.list = Some((list.into(), choices));
            s.tell();
        }
        Ok(())
    }

    fn choose(&self, s: &mut State, at: Option<u32>) {
        let tab = s.browser.as_mut().and_then(Browser::tab);
        let Some((list, _)) = tab.and_then(|t| t.list.take()) else {
            return;
        };
        // The list of the browser itself is still open.
        for how in ["keyDown", "keyUp"] {
            s.order("Input.dispatchKeyEvent", press(how, "Escape"));
        }
        if let Some(at) = at {
            s.order(
                "Runtime.callFunctionOn",
                json!({"objectId": list, "functionDeclaration": CHOOSE,
                    "arguments": [{"value": at}], "userGesture": true}),
            );
        }
        s.tell();
    }

    // The agent

    async fn fulfil(self: &Arc<Self>, wish: Wish, until: Instant) -> Result<Answer, Answer> {
        if let Wish::Open { url } = &wish {
            // Whoever wrote the request, the rule holds here.
            let url = address(url).ok_or_else(|| Answer::new(2, NO_WEB))?;
            return self.open(&url, until).await;
        }
        {
            let s = self.state.lock();
            if s.browser.is_none() {
                return Err(no(if s.trouble.is_none() { NONE } else { ENDED }));
            }
        }
        let reads = matches!(wish, Wish::Read { .. });
        if !reads {
            self.not_in_use()?;
        }
        if let Wish::Close = wish {
            let mut s = self.state.lock();
            s.trouble = None;
            self.close(&mut s);
            return Ok(Answer::new(0, "The browser is closed."));
        }
        let session = self.session()?;
        let asked = {
            let s = self.state.lock();
            s.browser.as_ref().and_then(|b| b.question(&session))
        };
        let all = matches!(wish, Wish::Read { all: true });
        match (&asked, &wish) {
            (Some(_), Wish::Yes | Wish::No) => {}
            (Some(question), _) => return Err(no(question)),
            (None, Wish::Yes | Wish::No) => return Err(no("the page asks nothing.")),
            _ => {}
        }
        if !reads {
            self.show();
        }
        let done = match wish {
            Wish::Click { what } => {
                let control = self.find(&session, &what, until).await?;
                self.click(&session, &control, until).await
            }
            Wish::Type { what, text } => {
                let control = self.find(&session, &what, until).await?;
                self.fill(&session, &control, &text, until).await
            }
            Wish::Key { name } => self.press(&session, &name, until).await,
            Wish::Back => match self.back(until).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(no("there is no page before this one.")),
                Err(answer) => Err(answer),
            },
            Wish::Yes | Wish::No => {
                let how = json!({"accept": matches!(wish, Wish::Yes)});
                let reply = self.call(&session, ANSWERS, how, until);
                match reply.await {
                    // The person was faster.
                    Err(Failed::Refused) => Ok(()),
                    reply => or_changed(reply).map(drop),
                }
            }
            Wish::Read { .. } | Wish::Open { .. } | Wish::Close => Ok(()),
        };
        done?;
        self.report(all, until).await
    }

    async fn open(self: &Arc<Self>, url: &str, until: Instant) -> Result<Answer, Answer> {
        let command = self.core.setup.config.browser.found().ok_or_else(|| {
            no("no Chromium or Chrome was found. Ask the user to install one, or use \"ade show\".")
        })?;
        self.core.may("browse", until).await?;
        self.not_in_use()?;
        let starts_now = {
            let mut s = self.state.lock();
            let none = s.browser.is_none();
            if none {
                self.start(&mut s, &command)?;
            }
            none
        };
        let starts = until.min(Instant::now() + STARTS);
        let session = loop {
            match self.session() {
                Ok(session) => break session,
                Err(_) if self.state.lock().browser.is_none() => {
                    let s = self.state.lock();
                    let why = crate::text::short(
                        &crate::text::one_line(s.trouble.as_deref().unwrap_or_default()),
                        500,
                    );
                    let why = why.trim_end_matches('.');
                    return Err(no(format!("the browser did not start: {why}.")));
                }
                Err(_) if Instant::now() > starts => {
                    self.close(&mut self.state.lock());
                    return Err(no("the browser did not start: it does not answer."));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };
        if starts_now {
            // Its first page has taken all orders before this one, so that no
            // news about the way to the address is missed.
            let nothing = json!({"expression": "0"});
            or_changed(
                self.call(&session, "Runtime.evaluate", nothing, until)
                    .await,
            )?;
        }
        self.show();
        let loads = until.min(Instant::now() + LOADS);
        let reply = self.order(&session, "Page.navigate", json!({"url": url}));
        let reply = match tokio::time::timeout_at(loads, reply).await {
            Err(_) => {
                let text = "Still loading. Use \"ade browse read\" in a moment.";
                return Ok(Answer::new(0, text));
            }
            Ok(reply) => reply.unwrap_or_else(|_| Err(Failed::Stopped(ENDED.into()))),
        };
        let went = reply.map_err(|failed| match failed {
            Failed::Refused => Answer::new(2, "this is no valid address."),
            Failed::Stopped(why) => no(why),
        })?;
        let error = went["errorText"].as_str().unwrap_or_default();
        // A download ends like this too, and has a note.
        if !error.is_empty() && error != "net::ERR_ABORTED" {
            let error = error.trim_start_matches("net::");
            return Err(no(format!("the page did not open: {error}.")));
        }
        self.report(false, until).await
    }

    fn not_in_use(&self) -> Result<(), Answer> {
        let used = self.state.lock().used;
        match used.is_some_and(|at| at.elapsed() < IN_USE) {
            true => Err(no("the user is using the browser. Try again in a moment.")),
            false => Ok(()),
        }
    }

    /// The page that is shown now. A command keeps to it.
    fn session(&self) -> Result<String, Answer> {
        let mut s = self.state.lock();
        let browser = s.browser.as_mut().ok_or_else(|| no(ENDED))?;
        let tab = browser.tab().ok_or_else(|| no(NONE))?;
        Ok(tab.session.clone())
    }

    fn order(&self, session: &str, method: &str, params: Value) -> oneshot::Receiver<Reply> {
        let mut s = self.state.lock();
        let Some(browser) = &mut s.browser else {
            return oneshot::channel().1;
        };
        // The page stands still while it asks, and would not answer.
        if let Some(question) = browser.question(session)
            && method != ANSWERS
        {
            let (tell, wait) = oneshot::channel();
            let _ = tell.send(Err(Failed::Stopped(question)));
            return wait;
        }
        browser.order(session, method, params)
    }

    async fn call(&self, session: &str, method: &str, params: Value, until: Instant) -> Reply {
        let until = until.min(Instant::now() + REACTS);
        let stopped = |why: &str| Err(Failed::Stopped(why.into()));
        let reply = self.order(session, method, params);
        match tokio::time::timeout_at(until, reply).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => stopped(ENDED),
            Err(_) => stopped("the page does not react. \"ade browse URL\" opens another one."),
        }
    }

    /// Runs one of the functions above on an element.
    async fn run(
        &self,
        session: &str,
        object: &str,
        function: &str,
        arguments: Value,
        until: Instant,
    ) -> Result<Value, Answer> {
        let params = json!({"objectId": object, "functionDeclaration": function,
            "arguments": arguments, "returnByValue": true, "userGesture": true});
        let reply = self.call(session, "Runtime.callFunctionOn", params, until);
        let mut reply = or_changed(reply.await)?;
        Ok(reply["result"]["value"].take())
    }

    async fn find(&self, session: &str, what: &str, until: Instant) -> Result<Control, Answer> {
        if let Ok(number) = what.parse::<usize>() {
            let control = {
                let mut s = self.state.lock();
                let tab = s.browser.as_mut().and_then(Browser::tab);
                let tab = tab.filter(|t| t.session == session && !t.controls.is_empty());
                let controls = &tab.ok_or_else(|| no(CHANGED))?.controls;
                let found = number.checked_sub(1).and_then(|i| controls.get(i));
                found.cloned()
            };
            let control = control.ok_or_else(|| no(format!("there is no control {number}.")))?;
            // It may be another one by now, although it is in the same place.
            let which = json!({"backendNodeId": control.node, "fetchRelatives": false});
            let now = self.call(session, "Accessibility.getPartialAXTree", which, until);
            let now = or_changed(now.await)?;
            return match read::control(&now["nodes"][0]) {
                Some(now) if now == control => Ok(control),
                _ => Err(no(CHANGED)),
            };
        }
        let tree = self.tree(session, until).await?;
        let mut found = read::read(&tree, true).controls;
        found.retain(|c| c.name == what);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(no(
                "there is no control with this name. \"ade browse read\" shows them.",
            )),
            _ => Err(no("several controls have this name. Use a number.")),
        }
    }

    async fn tree(&self, session: &str, until: Instant) -> Result<Value, Answer> {
        let tree = self.call(session, "Accessibility.getFullAXTree", json!({}), until);
        or_changed(tree.await)
    }

    async fn click(&self, session: &str, control: &Control, until: Instant) -> Result<(), Answer> {
        let node = json!({"backendNodeId": control.node});
        let hidden = || no("this control cannot be seen, so it cannot be clicked.");
        for method in ["DOM.scrollIntoViewIfNeeded", "DOM.getContentQuads"] {
            let reply = match self.call(session, method, node.clone(), until).await {
                Err(Failed::Refused) => return Err(hidden()),
                reply => or_changed(reply)?,
            };
            if method == "DOM.scrollIntoViewIfNeeded" {
                continue;
            }
            let quads = reply["quads"].as_array().into_iter().flatten();
            let (x, y) = quads.filter_map(middle).next().ok_or_else(hidden)?;
            for (how, clicks) in [("Moved", 0), ("Pressed", 1), ("Released", 1)] {
                let button = if clicks > 0 { "left" } else { "none" };
                let params = json!({"type": format!("mouse{how}"), "x": x, "y": y,
                    "button": button, "clickCount": clicks});
                let reply = self.call(session, "Input.dispatchMouseEvent", params, until);
                self.gone_is_fine(reply.await, session)?;
            }
        }
        Ok(())
    }

    async fn fill(
        &self,
        session: &str,
        control: &Control,
        text: &str,
        until: Instant,
    ) -> Result<(), Answer> {
        let node = json!({"backendNodeId": control.node});
        let object = self.call(session, "DOM.resolveNode", node, until).await;
        let object = or_changed(object)?;
        let object = object["object"]["objectId"].as_str().unwrap_or_default();
        let value = json!([{"value": text}]);
        let how = self.run(session, object, FILL, value, until).await?;
        match how.as_str().unwrap_or_default() {
            "ready" if text.is_empty() => self.press(session, "Backspace", until).await,
            "ready" => {
                let text = json!({"text": text});
                let reply = self.call(session, "Input.insertText", text, until);
                self.gone_is_fine(reply.await, session)
            }
            "list" => {
                let list = self.run(session, object, CHOICES, json!([]), until).await?;
                let choices = list["choices"].as_array().into_iter().flatten();
                let at = choices
                    .enumerate()
                    .position(|(i, c)| c == text && list["off"][i] != true);
                let at = at.ok_or_else(|| no("the list does not offer this."))?;
                let at = json!([{"value": at}]);
                self.run(session, object, CHOOSE, at, until).await.map(drop)
            }
            "done" => Ok(()),
            "fixed" => Err(no("this field cannot be changed.")),
            "wrong" => Err(no(
                "the field does not take this. Write a date as 2026-01-31, a time as 09:30.",
            )),
            _ => Err(no("this is no field for text. Use \"ade browse click\".")),
        }
    }

    async fn press(&self, session: &str, name: &str, until: Instant) -> Result<(), Answer> {
        for how in ["keyDown", "keyUp"] {
            let reply = self.call(session, "Input.dispatchKeyEvent", press(how, name), until);
            self.gone_is_fine(reply.await, session)?;
        }
        Ok(())
    }

    /// A page may close itself when it is clicked. Then another one is shown.
    fn gone_is_fine(&self, reply: Reply, session: &str) -> Result<(), Answer> {
        match reply {
            Err(Failed::Stopped(_)) if self.session().is_ok_and(|now| now != session) => Ok(()),
            Err(Failed::Refused) => Ok(()),
            reply => or_changed(reply).map(drop),
        }
    }

    /// The page before, or the one that has opened this one. False if there is
    /// none.
    async fn back(&self, until: Instant) -> Result<bool, Answer> {
        let session = self.session()?;
        let past = self.call(&session, "Page.getNavigationHistory", json!({}), until);
        let past = or_changed(past.await)?;
        let now = past["currentIndex"].as_u64().unwrap_or(0) as usize;
        let entry = now.checked_sub(1).map(|i| &past["entries"][i]);
        let entry = entry.filter(|e| e["url"] != "about:blank");
        if let Some(entry) = entry {
            let entry = json!({"entryId": entry["id"]});
            let reply = self.call(&session, "Page.navigateToHistoryEntry", entry, until);
            return or_changed(reply.await).map(|_| true);
        }
        let closes = {
            let mut s = self.state.lock();
            s.browser.as_mut().is_some_and(Browser::close_tab)
        };
        while closes && Instant::now() < until && self.session().is_ok_and(|s| s == session) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(closes)
    }

    /// The answer to every command: what the page is like, once it is ready.
    async fn report(&self, all: bool, until: Instant) -> Result<Answer, Answer> {
        if let Some(tab) = self.state.lock().browser.as_mut().and_then(Browser::tab) {
            tab.changed = Instant::now();
        }
        // Some time is left to read it.
        let loads = Instant::now() + LOADS;
        let loads = loads.min(until - Duration::from_secs(4));
        let quiet = loop {
            {
                let mut s = self.state.lock();
                let browser = s.browser.as_mut().ok_or_else(|| no(ENDED))?;
                let tab = browser.tab().ok_or_else(|| no(NONE))?;
                if let Some(question) = &tab.question {
                    return Err(no(question.told()));
                }
                if tab.is_quiet() {
                    break true;
                }
            }
            if Instant::now() > loads {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let text = self.read(all, until).await?;
        let mut s = self.state.lock();
        let mut lines = vec![];
        if !quiet {
            lines.push("Still loading.".into());
        }
        if std::mem::take(&mut s.news) {
            lines.push("The user has used the browser since your last command.".into());
        }
        lines.append(&mut s.notes);
        lines.push(text);
        Ok(Answer::new(0, lines.join("\n")))
    }

    /// The page as text. From now on the agent knows these numbers.
    async fn read(&self, all: bool, until: Instant) -> Result<String, Answer> {
        let session = self.session()?;
        let tree = self.tree(&session, until).await?;
        let read = read::read(&tree, all);
        let title = tree["nodes"][0]["name"]["value"].as_str();
        let title = crate::text::one_line(title.unwrap_or_default());
        let mut s = self.state.lock();
        let tab = s.browser.as_mut().and_then(Browser::tab);
        let tab = tab.filter(|t| t.session == session);
        let tab = tab.ok_or_else(|| no(CHANGED))?;
        tab.controls = read.controls;
        let url = crate::text::short(&tab.url, 500);
        let mut text = fenced(&format!("{title}\n{url}\n{}", read.text));
        if read.cut {
            text += "\nThis is not all. \"ade browse read --all\" prints the rest too.";
        }
        Ok(text)
    }

    /// Puts a picture of the page where the agent can look at it.
    async fn picture(&self, until: Instant) -> Option<String> {
        let session = self.session().ok()?;
        let how = json!({"format": "png"});
        let shot = self.call(&session, "Page.captureScreenshot", how, until);
        let shot = shot.await.ok()?;
        let png = BASE64_STANDARD.decode(shot["data"].as_str()?).ok()?;
        let path = self.core.setup.command.with_file_name("browser.png");
        private(&path, &png).ok()?;
        Some(path.display().to_string())
    }
}

fn press(how: &str, name: &str) -> Value {
    let mut press = key(name).unwrap_or_default();
    press["type"] = how.into();
    if how == "keyUp" {
        press["text"] = "".into();
    }
    press
}

/// The middle of four corners, if there is something between them.
fn middle(quad: &Value) -> Option<(f64, f64)> {
    let at = |i: usize| quad[i].as_f64();
    let (x, y) = ((at(0)? + at(4)?) / 2.0, (at(1)? + at(5)?) / 2.0);
    let area = (at(4)? - at(0)?) * (at(5)? - at(1)?);
    (area.abs() > 1.0).then_some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_wishes() {
        let wish = |line: &[&str]| {
            let (head, _) = ask(&[&["browse"], line].concat())?;
            assert_eq!(head["cmd"], "browse");
            Ok::<_, crate::module::Failure>(format!("{:?}", Wish::deserialize(head).unwrap()))
        };
        for (line, is) in [
            (
                &["localhost:80"][..],
                "Open { url: \"http://localhost:80\" }",
            ),
            (&["read", "--all"], "Read { all: true }"),
            (&["click", "Add", "it"], "Click { what: \"Add it\" }"),
            (&["type", "2", ""], "Type { what: \"2\", text: \"\" }"),
            (&["key", "Enter"], "Key { name: \"Enter\" }"),
            (&["yes"], "Yes"),
        ] {
            assert_eq!(wish(line), Ok(is.into()));
        }
        let wrong: [&[&str]; 8] = [
            &[],
            &["click"],
            &["type", "2"],
            &["key", "F5"],
            &["key"],
            &["file:///etc/passwd"],
            &["reload"],
            &["a.example", "b.example"],
        ];
        for line in wrong {
            assert_eq!(wish(line).unwrap_err().0, 2, "{line:?}");
        }
    }

    #[test]
    fn a_command_of_its_own_is_checked() {
        let settings = |command: &[&str]| Settings {
            command: Some(command.iter().map(|c| c.to_string()).collect()),
        };
        assert!(settings(&[]).check().is_err());
        assert!(settings(&[""]).check().is_err());
        assert!(settings(&["x"]).check().is_ok());
        assert_eq!(settings(&["/no/such"]).found().unwrap(), ["/no/such"]);
    }

    #[test]
    fn an_address_needs_no_scheme() {
        for (text, url) in [
            ("http://a.example/x y", "http://a.example/x y"),
            ("HTTPS://a.example", "HTTPS://a.example"),
            ("a.example", "https://a.example"),
            ("a.example:8443/x?u=b:c", "https://a.example:8443/x?u=b:c"),
            ("localhost", "http://localhost"),
            ("localhost:5173/cart", "http://localhost:5173/cart"),
            ("shop.localhost:80", "http://shop.localhost:80"),
            ("127.0.0.1:80", "http://127.0.0.1:80"),
            ("[::1]:80", "http://[::1]:80"),
            ("[::1]", "http://[::1]"),
            ("127.evil.example", "https://127.evil.example"),
        ] {
            assert_eq!(address(text).as_deref(), Some(url));
        }
    }

    #[test]
    fn only_the_web_can_be_opened() {
        for text in [
            "file:///etc/passwd",
            "FILE:/etc/passwd",
            "file:\\\\etc",
            " file:///etc/passwd",
            "fi\nle:///etc/passwd",
            "view-source:http://a.example",
            "chrome://settings",
            "about:blank",
            "data:text/html,x",
            "javascript:alert(1)",
            "blob:http://a.example/1",
            "filesystem:http://a.example/x",
            "ftp://a.example",
            "http:/a.example",
            "/etc/passwd",
            "",
            "reload",
        ] {
            assert_eq!(address(text), None, "{text}");
        }
    }

    #[test]
    fn pages_cannot_lead_elsewhere() {
        for url in [
            "http://a.example/",
            "https://a.example/",
            "about:blank",
            "chrome-error://chromewebdata/",
            "blob:https://a.example/1",
        ] {
            assert!(of_the_web(url), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "chrome://settings/",
            "data:text/html,x",
            "view-source:http://a.example/",
            "blob:file:///x",
            "blob:null/1",
            "filesystem:file:///x",
        ] {
            assert!(!of_the_web(url), "{url}");
        }
    }
}
