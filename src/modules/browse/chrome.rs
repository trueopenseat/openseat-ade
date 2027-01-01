//! The browser: its process, and the pages that are open in it.
//!
//! It is spoken to in the DevTools protocol, over two pipes and not over a
//! port, which other accounts could reach. When the pipes close it ends by
//! itself, also if this program was killed.

use super::ANSWERS;
use super::read::Control;
use crate::module::Later;
use crate::term::end;
use rustix::process::Pid;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

/// The browser reads and writes on the numbers 3 and 4. A shell puts ordinary
/// pipes there.
const PIPES: &str = r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#;

const OPTIONS: [&str; 11] = [
    "--headless",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-breakpad",
    "--disable-component-update",
    "--disable-sync",
    "--mute-audio",
    // Not the keyring of the person
    "--password-store=basic",
    "about:blank",
];

/// A page without a word for so long is ready.
const QUIET: Duration = Duration::from_millis(500);
/// A request that takes longer waits for news, and not for the page.
const LONG: Duration = Duration::from_secs(5);

pub enum Failed {
    /// The browser says no.
    Refused,
    /// It cannot say anything now, for this reason.
    Stopped(String),
}

const CRASHED: &str = "the page has crashed. \"ade browse URL\" opens it again.";

pub type Reply = Result<Value, Failed>;

pub struct Question {
    pub text: String,
    /// Whether there is something to choose.
    pub choice: bool,
    /// What the page proposes, if it wants a text.
    pub suggestion: Option<String>,
}

/// A field of the page that waits for files of the person.
pub struct Upload {
    /// The person's answer names it, so that no other field gets the files.
    pub number: u64,
    /// The field itself, once it is known. Its number would not do: in a page
    /// that comes meanwhile, another field may have the same one.
    pub object: Option<String>,
    pub many: bool,
}

/// One page. The newest is shown.
pub struct Tab {
    pub session: String,
    target: String,
    pub url: String,
    pub question: Option<Question>,
    /// Until another page opens here.
    pub crashed: bool,
    /// What the agent knows by its number.
    pub controls: Vec<Control>,
    /// An opened list, or a field for a date or a colour, which waits for the
    /// person's choice.
    pub list: Option<(String, Value)>,
    pub upload: Option<Upload>,
    pub changed: Instant,
    loading: BTreeSet<String>,
    requests: BTreeMap<String, Instant>,
}

impl Tab {
    pub fn is_quiet(&self) -> bool {
        self.loading.is_empty()
            && self.changed.elapsed() >= QUIET
            && self.requests.values().all(|since| since.elapsed() > LONG)
    }
}

/// What an event means for the module.
pub enum News {
    None,
    /// The person has to see something else than the picture.
    Changed,
    /// A picture of the page, in Base64, and its size there.
    Picture(Value),
    /// For the agent.
    Note(String),
    /// The page wants files: which `Upload` it is, and the number of the
    /// browser for the field.
    Upload(u64, Value),
    /// No pictures come, because the page is on its way to another address.
    Blind,
    /// The last page has closed itself.
    Empty,
}

pub struct Browser {
    /// Tells it from the ones before.
    pub start: u64,
    orders: mpsc::UnboundedSender<Vec<u8>>,
    number: u64,
    waiting: BTreeMap<u64, (String, oneshot::Sender<Reply>)>,
    pub tabs: Vec<Tab>,
    /// The page whose pictures come, and the number of the order for it.
    cast: Option<(String, u64)>,
    size: (u32, u32),
    uploads: u64,
}

/// Starts it. The last value waits for the end, and gives the reason that the
/// browser has named.
pub fn start(
    command: &[String],
    profile: &Path,
    number: u64,
    size: (u32, u32),
    sharp: bool,
    hear: impl Fn(Value) + Send + 'static,
) -> std::io::Result<(Browser, Pid, Later<String>)> {
    let mut child = Command::new("sh")
        .args(["-c", PIPES, "sh"])
        .args(command)
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(sharp.then_some("--force-device-scale-factor=2"))
        .args(OPTIONS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let id = child.id().and_then(|id| Pid::from_raw(id as i32));
    let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(group), (Some(mut to), Some(from), Some(errors))) = (id, pipes) else {
        return Err(std::io::Error::other("it ended at once"));
    };

    let (orders, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
    let closed = tokio::spawn(async move {
        while let Some(order) = queue.recv().await {
            if to.write_all(&order).await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        let mut from = BufReader::new(from);
        let mut message = vec![];
        while from.read_until(0, &mut message).await.is_ok_and(|n| n > 0) {
            message.pop();
            if let Ok(message) = serde_json::from_slice(&message) {
                hear(message);
            }
            message.clear();
        }
    });
    let reason = tokio::spawn(reason(BufReader::new(errors)));
    let over = Box::pin(async move {
        tokio::select! {
            _ = child.wait() => {}
            _ = closed => {
                let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            }
        }
        // What is left of it
        end(group, Duration::from_millis(500)).await;
        reason.await.unwrap_or_default()
    });

    let mut browser = Browser {
        start: number,
        orders,
        number: 0,
        waiting: BTreeMap::new(),
        tabs: vec![],
        cast: None,
        size,
        uploads: 0,
    };
    browser.order(
        "",
        "Browser.setDownloadBehavior",
        json!({"behavior": "deny", "eventsEnabled": true}),
    );
    browser.order("", "Target.setDiscoverTargets", json!({"discover": true}));
    browser.order(
        "",
        "Target.setAutoAttach",
        // A new page waits until it is known here.
        json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
            "filter": [{"type": "page"}]}),
    );
    Ok((browser, group, over))
}

/// The line that tells most: the first fatal one, or else the last.
async fn reason(mut errors: impl AsyncBufReadExt + Unpin) -> String {
    let (mut best, mut fatal, mut line) = (String::new(), false, vec![]);
    while errors
        .read_until(b'\n', &mut line)
        .await
        .is_ok_and(|n| n > 0)
    {
        let text = String::from_utf8_lossy(&line).trim().to_string();
        line.clear();
        if !fatal && !text.is_empty() {
            fatal = text.contains(":FATAL:");
            // Without the time and the place in the source
            best = match text.split_once("] ") {
                Some((place, text)) if place.starts_with('[') => text.into(),
                _ => text,
            };
        }
    }
    best
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

impl Browser {
    /// Sends an order to a page, or without a session to the browser itself.
    pub fn order(
        &mut self,
        session: &str,
        method: &str,
        params: Value,
    ) -> oneshot::Receiver<Reply> {
        self.number += 1;
        let mut order = json!({"id": self.number, "method": method, "params": params});
        if !session.is_empty() {
            order["sessionId"] = session.into();
        }
        let mut order = order.to_string().into_bytes();
        order.push(0);
        let (tell, wait) = oneshot::channel();
        if self.orders.send(order).is_ok() {
            self.waiting.insert(self.number, (session.into(), tell));
        }
        wait
    }

    pub fn tab(&mut self) -> Option<&mut Tab> {
        self.tabs.last_mut()
    }

    fn of(&mut self, session: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.session == session)
    }

    /// Why this page cannot follow such an order now, in the words for the agent.
    pub fn hindered(&self, session: &str, method: &str) -> Option<String> {
        let tab = self.tabs.iter().find(|t| t.session == session)?;
        if tab.crashed {
            return (method != "Page.navigate").then(|| CRASHED.into());
        }
        let question = tab.question.as_ref().filter(|_| method != ANSWERS);
        question.map(Question::told)
    }

    /// Nobody gets an answer from this page now.
    fn give_up(&mut self, session: &str, why: &str) {
        let these = self.waiting.extract_if(.., |_, (s, _)| s == session);
        for (_, (_, tell)) in these {
            let _ = tell.send(Err(Failed::Stopped(why.into())));
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        if self.size != size {
            self.size = size;
            self.fit();
        }
    }

    /// Gives the page that is shown the size of the panel.
    fn fit(&mut self) {
        let (width, height) = self.size;
        if let Some(session) = self.tab().map(|t| t.session.clone()) {
            self.order(
                &session,
                "Emulation.setDeviceMetricsOverride",
                json!({"width": width, "height": height, "deviceScaleFactor": 0, "mobile": false}),
            );
        }
    }

    /// Lets the pictures of the newest page come, or none. With `anew`, one
    /// comes also if nothing moves.
    pub fn cast(&mut self, wanted: bool, anew: bool) {
        let session = self.tabs.last().filter(|t| wanted && !t.crashed);
        let session = session.map(|t| t.session.clone());
        if self.casts() == session.as_deref() && !anew {
            return;
        }
        if let Some((old, _)) = self.cast.take() {
            self.order(&old, "Page.stopScreencast", json!({}));
        }
        if let Some(new) = session {
            let how = json!({"format": "jpeg", "quality": 60});
            self.order(&new, "Page.startScreencast", how);
            self.cast = Some((new, self.number));
        }
    }

    fn casts(&self) -> Option<&str> {
        self.cast.as_ref().map(|(session, _)| session.as_str())
    }

    /// The person has the last picture, so that the next one can come.
    pub fn seen(&mut self, session: &str, number: &Value) {
        if self.casts() == Some(session) {
            let number = json!({"sessionId": number});
            self.order(session, "Page.screencastFrameAck", number);
        }
    }

    fn opened(&mut self, params: &Value) {
        let session = text(&params["sessionId"]);
        let target = &params["targetInfo"];
        for method in ["Page.enable", "Network.enable"] {
            self.order(&session, method, json!({}));
        }
        let files = "Page.setInterceptFileChooserDialog";
        self.order(&session, files, json!({"enabled": true}));
        self.order(&session, "Runtime.runIfWaitingForDebugger", json!({}));
        self.tabs.push(Tab {
            session,
            target: text(&target["targetId"]),
            url: text(&target["url"]),
            question: None,
            crashed: false,
            controls: vec![],
            list: None,
            upload: None,
            changed: Instant::now(),
            loading: BTreeSet::new(),
            requests: BTreeMap::new(),
        });
        self.fit();
    }

    /// Closes the page that is shown, if another one is below it.
    pub fn close_tab(&mut self) -> bool {
        let target = self.tabs.last().map(|t| t.target.clone());
        let more = self.tabs.len() > 1;
        if let Some(target) = target.filter(|_| more) {
            self.order("", "Target.closeTarget", json!({"targetId": target}));
        }
        more
    }

    pub fn hear(&mut self, message: Value) -> News {
        if let Some(number) = message["id"].as_u64() {
            if let Some((_, tell)) = self.waiting.remove(&number) {
                let _ = tell.send(match message.get("result") {
                    Some(result) => Ok(result.clone()),
                    None => Err(Failed::Refused),
                });
            }
            if message.get("error").is_some() && self.cast.take_if(|(_, n)| *n == number).is_some()
            {
                return News::Blind;
            }
            return News::None;
        }
        let params = &message["params"];
        let session = message["sessionId"].as_str().unwrap_or_default();
        match message["method"].as_str().unwrap_or_default() {
            "Target.attachedToTarget" => {
                self.opened(params);
                return News::Changed;
            }
            "Target.detachedFromTarget" => {
                let gone = text(&params["sessionId"]);
                self.tabs.retain(|t| t.session != gone);
                self.give_up(&gone, "the page has closed itself.");
                let Some(tab) = self.tab() else {
                    return News::Empty;
                };
                tab.changed = Instant::now();
                let session = tab.session.clone();
                self.order(&session, "Page.bringToFront", json!({}));
                self.fit();
                return News::Changed;
            }
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let tab = self.tabs.iter_mut().find(|t| info["targetId"] == *t.target);
                if let Some(tab) = tab {
                    tab.url = text(&info["url"]);
                    return News::Changed;
                }
            }
            "Target.targetCrashed" => {
                let mut tabs = self.tabs.iter_mut();
                if let Some(tab) = tabs.find(|t| params["targetId"] == *t.target) {
                    tab.crashed = true;
                    tab.question = None;
                    tab.list = None;
                    tab.upload = None;
                    tab.controls.clear();
                    tab.loading.clear();
                    tab.requests.clear();
                    let session = tab.session.clone();
                    self.give_up(&session, CRASHED);
                    return News::Changed;
                }
            }
            "Browser.downloadWillBegin" => {
                let name = crate::text::one_line(&text(&params["suggestedFilename"]));
                let name = crate::text::short(&name, 100).replace('"', "'");
                return News::Note(format!("Downloads are refused, also of \"{name}\"."));
            }
            "Page.screencastFrame" => {
                if self.casts() == Some(session) {
                    return News::Picture(params.clone());
                }
            }
            "Page.javascriptDialogOpening" => return self.asks(session, params),
            // Without a field, nothing could take the files.
            "Page.fileChooserOpened" if params["backendNodeId"].is_i64() => {
                self.uploads += 1;
                let number = self.uploads;
                if let Some(tab) = self.of(session) {
                    tab.upload = Some(Upload {
                        number,
                        object: None,
                        many: params["mode"] == "selectMultiple",
                    });
                    return News::Upload(number, params["backendNodeId"].clone());
                }
            }
            _ => return self.moves(session, &message),
        }
        News::None
    }

    fn asks(&mut self, session: &str, params: &Value) -> News {
        let leaves = params["type"] == "beforeunload";
        let question = Question {
            text: match leaves {
                true => "Leave the page? What you entered may be lost.".into(),
                false => text(&params["message"]),
            },
            choice: params["type"] != "alert",
            suggestion: (params["type"] == "prompt").then(|| text(&params["defaultPrompt"])),
        };
        let why = question.told();
        if let Some(tab) = self.of(session) {
            tab.question = Some(question);
        }
        // The page stands still until somebody answers.
        self.give_up(session, &why);
        News::Changed
    }

    /// What tells whether the page is ready.
    fn moves(&mut self, session: &str, message: &Value) -> News {
        let Some(tab) = self.of(session) else {
            return News::None;
        };
        let params = &message["params"];
        let frame = || text(&params["frameId"]);
        let request = || text(&params["requestId"]);
        match message["method"].as_str().unwrap_or_default() {
            "Page.javascriptDialogClosed" => {
                tab.question = None;
                tab.changed = Instant::now();
                return News::Changed;
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                tab.crashed = false;
                tab.controls.clear();
                tab.list = None;
                tab.upload = None;
                tab.url = text(&params["frame"]["url"]);
                tab.changed = Instant::now();
                return News::Changed;
            }
            "Page.frameStartedLoading" => {
                tab.loading.insert(frame());
            }
            "Page.frameStoppedLoading" | "Page.frameDetached" => {
                tab.loading.remove(&frame());
            }
            "Network.requestWillBeSent" => {
                let stays = ["EventSource", "Media", "Ping", "WebSocket"];
                if stays.iter().any(|s| params["type"] == *s) {
                    return News::None;
                }
                tab.requests.insert(request(), Instant::now());
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                if tab.requests.remove(&request()).is_none() {
                    return News::None;
                }
            }
            _ => return News::None,
        }
        tab.changed = Instant::now();
        News::None
    }
}

impl Question {
    pub fn told(&self) -> String {
        let plain = |text: &str| {
            let text = crate::text::one_line(text).replace('"', "'");
            crate::text::short(&text, 500)
        };
        let text = plain(&self.text);
        match &self.suggestion {
            None => {
                format!("The page asks: \"{text}\" Use \"ade browse yes\" or \"ade browse no\".")
            }
            Some(suggestion) => format!(
                "The page asks for a text: \"{text}\" Use \"ade browse yes TEXT\" or \"ade browse no\". Without TEXT it gets \"{}\".",
                plain(suggestion)
            ),
        }
    }
}
