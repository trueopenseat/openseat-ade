//! A browser that the person and the agent share, and `ade browse`.
//!
//! One browser in each session, and one page that is shown. The agent reads
//! it as text, the person sees pictures of it; both can click and type.

mod agent;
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
use chrome::{Browser, Failed, News, Reply, Upload};
use rustix::process::Pid;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// How long a page may take for a single answer.
const REACTS: Duration = Duration::from_secs(8);

/// The order that answers a question of the page.
const ANSWERS: &str = "Page.handleJavaScriptDialog";

const NO_WEB: &str = "only http and https addresses can be opened, such as example.com. For a file, use \"ade show\".";
const NONE: &str = "no browser is open. \"ade browse URL\" opens a page.";
const CLOSED: &str = "the user has closed the browser. \"ade browse URL\" opens it again.";
const ENDED: &str = "the browser ended. \"ade browse URL\" starts it again.";
const TOO_LONG: &str = "this page is too long to find a name in 25 seconds. Use a number: \"ade browse read\" shows them.";
const CHANGED: &str = "the page has changed. Use \"ade browse read\".";

pub static MODULE: Module = Module {
    name: "browse",
    commands: &["browse"],
    help: "  ade browse URL         open a web page in a browser that the user sees and uses too. Prints its
                         text and its controls, with numbers
  ade browse click WHAT  press a control: its number, or its exact name
  ade browse type WHAT TEXT  fill in a field, or choose in a list
  ade browse key NAME    press Enter, Tab, Escape, Up, Down, Left or Right
  ade browse read        what is there now; with --all, more of a long page
  ade browse back        go to the page before
  ade browse yes|no      answer a question of the page; yes TEXT, if it asks for a text
  ade browse close       end the browser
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
            closed: false,
        };
        Arc::new(Browse {
            core,
            state: Lock::new(Level::Module, state),
            reads: tokio::sync::Mutex::new(()),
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
    Yes { text: Option<String> },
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
        ["yes", text @ ..] if !text.is_empty() => json!({"do": "yes", "text": text.join(" ")}),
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
    /// One of the choices of a list, what a field shall hold, or none.
    Choose {
        at: Option<u32>,
        text: Option<String>,
    },
    /// What is selected in the page goes to the person's clipboard.
    Copy {
        cut: bool,
    },
    /// The files that the person has chosen, or none.
    Files {
        /// Which question this answers: of which browser, and its number there.
        start: u64,
        number: u64,
        files: Vec<File>,
    },
    Go {
        url: String,
    },
    Back,
    Answer {
        yes: bool,
        text: Option<String>,
    },
    Close,
}

#[derive(Debug, Deserialize)]
struct File {
    name: String,
    /// In Base64
    data: String,
}

struct Browse {
    core: Arc<Core>,
    state: Lock<State>,
    /// One at a time reads a page, because it is switched on and off for that.
    reads: tokio::sync::Mutex<()>,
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
    /// Whether the person has closed it.
    closed: bool,
}

impl State {
    /// Tells the page all but the picture.
    fn tell(&mut self) {
        let mut head = json!({"t": "browse", "open": self.browser.is_some()});
        let start = self.browser.as_ref().map(|b| b.start);
        if let Some(tab) = self.browser.as_mut().and_then(Browser::tab) {
            head["url"] = tab.url.as_str().into();
            let question = tab.question.as_ref();
            head["question"] = question.map_or(
                Value::Null,
                |q| json!({"text": q.text, "choice": q.choice, "suggestion": q.suggestion}),
            );
            head["crashed"] = tab.crashed.into();
            head["list"] = tab.list.as_ref().map_or(Value::Null, |(_, l)| l.clone());
            let upload = tab.upload.as_ref().filter(|u| u.object.is_some());
            head["upload"] = upload.map_or(
                Value::Null,
                |u| json!({"start": start, "number": u.number, "many": u.many}),
            );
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

    /// Why there is no browser.
    fn none(&self) -> &'static str {
        match self.trouble {
            _ if self.closed => CLOSED,
            Some(_) => ENDED,
            None => NONE,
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

    /// Tells the person that no field took the files.
    fn lost(&self) {
        self.page.tell(json!({"t": "browse-lost"}), &[]);
    }

    /// The person's order to an element of the page.
    fn run(&mut self, object: &str, function: &str, arguments: Value) {
        let what = json!({"objectId": object, "functionDeclaration": function,
            "arguments": arguments, "userGesture": true});
        self.order("Runtime.callFunctionOn", what);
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
    reply.map_err(why)
}

fn why(failed: Failed) -> Answer {
    match failed {
        Failed::Refused => no(CHANGED),
        Failed::Stopped(why) => no(why),
    }
}

// These run in the page, and `this` is an element of it.

const CHOICES: &str = r"function () {
  if (this.tagName === 'INPUT') {
    const { type, value, min, max, step } = this
    return { type, value, min, max, step }
  }
  const names = [...this.options].map(o => o.label.trim())
  return { choices: names, off: [...this.options].map(o => o.disabled), at: this.selectedIndex }
}";

const CHOOSE: &str = r"function (at) {
  if (at === this.selectedIndex) return
  this.selectedIndex = at
  for (const t of ['input', 'change']) this.dispatchEvent(new Event(t, { bubbles: true }))
}";

/// Closes the calendar of the browser itself, if one is open.
const LEAVE: &str = "function () { this.blur() }";

const FOLDER: &str = "function () { return this.webkitdirectory }";

/// What is selected. A password is dots here.
const SELECTED: &str = r"(() => {
  let page = document
  while (page.activeElement?.contentDocument) page = page.activeElement.contentDocument
  return page.getSelection().toString()
})()";

/// The list at a place, or the field for a date or a colour, if one opens there.
const LIST_AT: &str = r"(x, y) => {
  let e = document.elementFromPoint(x, y)
  while (e?.shadowRoot) {
    const inner = e.shadowRoot.elementFromPoint(x, y)
    if (!inner || inner === e) break
    e = inner
  }
  e = e?.closest('select, input')
  if (!e || e.disabled) return null
  const opens = e.tagName === 'SELECT' ? !e.multiple && e.size < 2
    : !e.readOnly && /^(date|time|month|week|datetime-local|color)$/.test(e.type)
  return opens ? e : null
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
        s.closed = false;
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
        s.used = None;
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
            News::Upload(number, node) => {
                s.note(
                    "The page asks for a file. Only the user can choose one, in the panel.".into(),
                );
                let module = self.clone();
                tokio::spawn(async move { module.wanted(&session, number, node).await });
            }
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
            Act::Choose { at, text } => self.choose(s, at, text),
            Act::Copy { cut } => {
                let module = self.clone();
                tokio::spawn(async move { module.copy(cut).await });
            }
            Act::Files {
                start,
                number,
                files,
            } => {
                let browser = s.browser.as_mut().filter(|b| b.start == start);
                let tab = browser.and_then(Browser::tab);
                // Another field may have asked while the person was looking.
                let asked = tab.and_then(|tab| {
                    let upload = tab.upload.take_if(|u| u.number == number)?;
                    Some((tab.session.clone(), upload))
                });
                match asked {
                    Some((session, upload)) => {
                        s.tell();
                        if !files.is_empty() {
                            let give = self.clone().give(start, session, upload, files);
                            tokio::spawn(give);
                        }
                    }
                    None if !files.is_empty() => s.lost(),
                    None => {}
                }
            }
            Act::Go { url } => match address(&url) {
                Some(url) => s.order("Page.navigate", json!({"url": url})),
                // The address of the page comes back.
                None => {
                    s.tell();
                    s.page.tell(json!({"t": "browse-refused"}), &[]);
                }
            },
            Act::Back => {
                let module = self.clone();
                tokio::spawn(async move { module.back(Instant::now() + REACTS).await });
            }
            Act::Answer { yes, text } => {
                s.order(
                    ANSWERS,
                    json!({"accept": yes, "promptText": text.unwrap_or_default()}),
                );
            }
            Act::Close => {
                s.closed = s.browser.is_some();
                self.close(s);
            }
        }
    }

    async fn copy(&self, cut: bool) -> Result<(), Answer> {
        let until = Instant::now() + REACTS;
        let session = self.session()?;
        let code = json!({"expression": SELECTED, "returnByValue": true});
        let found = or_changed(self.call(&session, "Runtime.evaluate", code, until).await)?;
        let head = json!({"t": "browse-copied", "cut": cut, "text": found["result"]["value"]});
        self.state.lock().page.tell(head, &[]);
        Ok(())
    }

    /// Asks the person for files, once it is sure which field gets them.
    async fn wanted(&self, session: &str, number: u64, node: Value) -> Result<(), Answer> {
        let until = Instant::now() + REACTS;
        let field = self.call(
            session,
            "DOM.resolveNode",
            json!({"backendNodeId": node}),
            until,
        );
        let field = or_changed(field.await)?;
        let field = field["object"]["objectId"]
            .as_str()
            .ok_or_else(|| no(CHANGED))?;
        let folder = self.run(session, field, FOLDER, json!([]), until).await?;
        let mut s = self.state.lock();
        let tab = s.browser.as_mut().and_then(Browser::tab);
        // Another page would have come before the answer.
        let Some(tab) = tab.filter(|t| t.upload.as_ref().is_some_and(|u| u.number == number))
        else {
            return Ok(());
        };
        if folder == true {
            // The browser would take files for it, and give the page nothing.
            tab.upload = None;
            s.note("It asks for a whole folder, and that does not work here.".into());
            s.page
                .tell(json!({"t": "browse-lost", "folder": true}), &[]);
        } else if let Some(upload) = &mut tab.upload {
            upload.object = Some(field.into());
            s.tell();
        }
        Ok(())
    }

    /// Gives a field of the page the files that the person has chosen for it.
    /// They lie in the folder of its profile, and go with it.
    async fn give(self: Arc<Self>, start: u64, session: String, upload: Upload, files: Vec<File>) {
        let most = if upload.many { files.len() } else { 1 };
        let folder = format!("browser-{start}/given-{}", upload.number);
        let folder = self.core.setup.command.with_file_name(folder);
        let write = move || {
            let made = |path: &Path| std::fs::DirBuilder::new().mode(0o700).create(path);
            made(&folder)?;
            let files = files.into_iter().take(most).enumerate();
            let paths = files.map(|(i, file)| {
                // Two of them may have the same name.
                let folder = folder.join(i.to_string());
                made(&folder)?;
                let name = Path::new(&file.name).file_name();
                let path = folder.join(name.unwrap_or("file".as_ref()));
                let data = BASE64_STANDARD.decode(file.data);
                private(&path, &data.map_err(std::io::Error::other)?)?;
                Ok(path.display().to_string())
            });
            paths.collect::<std::io::Result<Vec<_>>>()
        };
        let given = async {
            let paths = tokio::task::spawn_blocking(write).await.ok()?.ok()?;
            let what = json!({"files": paths, "objectId": upload.object});
            let until = Instant::now() + REACTS;
            let reply = self.call(&session, "DOM.setFileInputFiles", what, until);
            reply.await.ok()
        };
        if given.await.is_none() {
            self.state.lock().lost();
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

    fn choose(&self, s: &mut State, at: Option<u32>, text: Option<String>) {
        let tab = s.browser.as_mut().and_then(Browser::tab);
        let Some((list, what)) = tab.and_then(|t| t.list.take()) else {
            return;
        };
        if what["type"].is_string() && what["type"] != "color" {
            // A calendar opens only at its button. Without one, Escape would
            // close what is around the field.
            s.run(&list, LEAVE, json!([]));
        } else {
            // What the browser itself has opened is still open.
            for how in ["keyDown", "keyUp"] {
                s.order("Input.dispatchKeyEvent", press(how, "Escape"));
            }
        }
        if let Some(at) = at {
            s.run(&list, CHOOSE, json!([{"value": at}]));
        } else if let Some(text) = text {
            s.run(&list, agent::FILL, json!([{"value": text}]));
        }
        s.tell();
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
            (&["yes"], "Yes { text: None }"),
            (&["yes", "Ada", "L"], "Yes { text: Some(\"Ada L\") }"),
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
