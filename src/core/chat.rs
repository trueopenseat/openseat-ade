//! The conversation with an agent that has no terminal, but speaks version 1
//! of the Agent Client Protocol (agentclientprotocol.com).

use super::page::Page;
use super::{Core, State};
use crate::core::agent::{Form, without_introduction};
use crate::text::short;
use rustix::process::Pid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// How much of the conversation is kept for a page that connects later.
const KEEP: usize = 2 << 20;
/// A longer text goes on in a new entry.
const LONG: usize = 256 << 10;
/// Of a longer text in a tool, only the start and the end are kept.
const PART: usize = 64 << 10;
/// What an entry takes besides its text.
const ENTRY: usize = 100;
/// The page gets what has changed at most this often.
const PACE: Duration = Duration::from_millis(50);

const SIGN_IN: i64 = -32000;

/// What the person does in the conversation, besides writing and starting.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
pub(super) enum Act {
    /// Ends the work on the last message, not the agent.
    Stop,
    Answer {
        question: u64,
        option: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Starting,
    Ready,
    Working,
    /// The person has stopped the work, and the agent has not said yet that
    /// it has.
    Stopping,
}

/// The request that the agent has not answered yet. There is at most one.
enum Call {
    Initialize,
    New,
    /// The earlier conversation, and whether its messages come again.
    Continue {
        again: bool,
    },
    Prompt,
}

/// What the agent can do, as it says.
#[derive(Default)]
struct Can {
    load: bool,
    resume: bool,
    system_prompt: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum What {
    User {
        text: String,
    },
    Text {
        text: String,
    },
    Thought {
        text: String,
    },
    /// Something that the ADE says.
    Note {
        text: String,
    },
    Plan {
        steps: Vec<Step>,
    },
    Tool(Tool),
    /// The agent wants to do something and needs a yes.
    Question {
        tool: Tool,
        options: Vec<Choice>,
        open: bool,
        /// The name of the option that the person took.
        answer: Option<String>,
    },
}

#[derive(Debug, Serialize)]
struct Step {
    text: String,
    state: String,
}

#[derive(Debug, Serialize)]
struct Choice {
    id: String,
    name: String,
}

/// Something that the agent does.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct Tool {
    id: String,
    /// The agent's own words. They can be wrong.
    title: String,
    does: String,
    state: String,
    input: Value,
    places: Vec<String>,
    content: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
enum Piece {
    Text {
        text: String,
    },
    /// `old` is missing for a new file.
    Difference {
        path: String,
        old: Option<String>,
        new: String,
    },
}

#[derive(Serialize)]
struct Entry {
    n: u64,
    #[serde(flatten)]
    what: What,
    #[serde(skip)]
    size: usize,
    #[serde(skip)]
    page_has: Has,
}

/// How much of an entry the page has.
#[derive(Clone, Copy, PartialEq)]
enum Has {
    /// Nothing, or something old.
    Old,
    /// The text up to here.
    Text(usize),
    All,
}

pub(super) struct Chat {
    to: mpsc::UnboundedSender<Value>,
    pub group: Pid,
    /// The agent, as the person calls it.
    name: String,
    folder: String,
    /// What the agent has to know about the panel, until it knows it.
    intro: Option<String>,
    can: Can,
    call: Option<Call>,
    calls: u64,
    /// The conversation, as the agent calls it.
    id: String,
    /// The last conversation that can be continued.
    pub last: Option<String>,
    /// Continue it at once.
    go_on: bool,

    stage: Stage,
    since: Instant,
    /// When the agent last said something.
    heard: Instant,
    entries: VecDeque<Entry>,
    size: usize,
    next: u64,
    /// The oldest went, to make room.
    dropped: bool,
    /// Tools at work of which an entry shows only a part. A question about
    /// one shows everything.
    wholes: HashMap<String, Tool>,
    /// The message that the last text belongs to, if the agent names it.
    message: Option<String>,
    /// Open questions: the number of the entry, and that of the request.
    questions: Vec<(u64, Value)>,

    /// The page does not have everything.
    changed: bool,
    /// It has to forget what it has.
    anew: bool,
    /// Somebody is telling it.
    telling: bool,
}

/// How the agent is started.
pub(super) struct Opening {
    pub name: String,
    pub folder: String,
    pub intro: String,
    pub last: Option<String>,
    pub go_on: bool,
}

impl Chat {
    pub fn new(to: mpsc::UnboundedSender<Value>, group: Pid, opening: Opening) -> Self {
        let now = Instant::now();
        let mut chat = Chat {
            to,
            group,
            name: opening.name,
            folder: opening.folder,
            intro: Some(opening.intro),
            can: Can::default(),
            call: None,
            calls: 0,
            id: String::new(),
            last: opening.last,
            go_on: opening.go_on,
            stage: Stage::Starting,
            since: now,
            heard: now,
            entries: VecDeque::new(),
            size: 0,
            next: 0,
            dropped: false,
            wholes: HashMap::new(),
            message: None,
            questions: vec![],
            changed: true,
            anew: true,
            telling: false,
        };
        // It offers the agent neither files nor terminals.
        let hello = json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
            },
            "clientInfo": {
                "name": "openseat-ade",
                "title": "OpenSeat ADE",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        chat.call(Call::Initialize, "initialize", hello);
        chat
    }

    // To the agent

    fn send(&self, mut message: Value) {
        message["jsonrpc"] = "2.0".into();
        let _ = self.to.send(message);
    }

    fn call(&mut self, call: Call, method: &str, params: Value) {
        self.calls += 1;
        self.call = Some(call);
        self.send(json!({"id": self.calls, "method": method, "params": params}));
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = Instant::now();
        self.changed = true;
    }

    /// Begins a conversation, or goes on with the last one.
    fn open(&mut self) {
        let mut params = json!({"cwd": self.folder, "mcpServers": []});
        if let Some(intro) = self.intro.as_ref().filter(|_| self.can.system_prompt) {
            let content = [json!({"type": "text", "text": intro})];
            params["systemPrompt"] = json!({"mode": "append", "content": content});
        }
        self.enter(Stage::Starting);
        let again = self.can.load;
        let last = self.last.clone().filter(|_| again || self.can.resume);
        match last.filter(|_| std::mem::take(&mut self.go_on)) {
            Some(last) => {
                params["sessionId"] = last.as_str().into();
                self.id = last;
                let method = if again {
                    "session/load"
                } else {
                    "session/resume"
                };
                self.call(Call::Continue { again }, method, params);
            }
            None => self.call(Call::New, "session/new", params),
        }
    }

    /// Nothing was said yet, so the person can go back to the last one.
    fn is_new(&self) -> bool {
        self.stage == Stage::Ready && self.entries.is_empty() && self.last.is_some()
    }

    pub fn go_on(&mut self) {
        if self.is_new() {
            self.go_on = true;
            self.open();
        }
    }

    /// The person's message. True if `last` is another conversation now.
    pub fn say(&mut self, text: String) -> bool {
        if self.stage != Stage::Ready || text.trim().is_empty() {
            return false;
        }
        let mut prompt = vec![];
        if let Some(intro) = self.intro.take().filter(|_| !self.can.system_prompt) {
            prompt.push(json!({"type": "text", "text": intro}));
        }
        prompt.push(json!({"type": "text", "text": text}));
        self.add(What::User { text });
        self.enter(Stage::Working);
        let params = json!({"sessionId": self.id, "prompt": prompt});
        self.call(Call::Prompt, "session/prompt", params);
        let can = self.can.load || self.can.resume;
        let new = can && self.last.as_ref() != Some(&self.id);
        if new {
            self.last = Some(self.id.clone());
        }
        new
    }

    pub fn act(&mut self, act: Act) {
        match act {
            Act::Stop => {
                if self.stage == Stage::Working {
                    self.send(json!({
                        "method": "session/cancel",
                        "params": {"sessionId": self.id},
                    }));
                    self.drop_questions();
                    self.enter(Stage::Stopping);
                }
            }
            Act::Answer { question, option } => self.answer(question, &option),
        }
    }

    /// Only an open question can be answered, and only with what it offers.
    fn answer(&mut self, question: u64, option: &str) {
        let Some(at) = self.questions.iter().position(|(n, _)| *n == question) else {
            return;
        };
        let Some(What::Question { options, .. }) = self.entry(question) else {
            return;
        };
        let Some(choice) = options.iter().find(|c| c.id == option) else {
            return;
        };
        let name = choice.name.clone();
        self.close(question, Some(name));
        let (_, id) = self.questions.remove(at);
        let outcome = json!({"outcome": "selected", "optionId": option});
        self.send(json!({"id": id, "result": {"outcome": outcome}}));
    }

    fn close(&mut self, question: u64, name: Option<String>) {
        if let Some(What::Question {
            tool, open, answer, ..
        }) = self.entry(question)
        {
            *tool = tool.in_short();
            *open = false;
            *answer = name;
        }
        self.weigh(question);
    }

    fn drop_questions(&mut self) {
        for (n, id) in std::mem::take(&mut self.questions) {
            self.close(n, None);
            self.cancelled(&id);
        }
    }

    fn cancelled(&self, id: &Value) {
        let outcome = json!({"outcome": "cancelled"});
        self.send(json!({"id": id, "result": {"outcome": outcome}}));
    }

    // From the agent

    /// Fails if the agent has to end, with the reason.
    pub fn hear(&mut self, message: &Value) -> Result<(), String> {
        self.heard = Instant::now();
        let params = &message["params"];
        let ours = params["sessionId"] == self.id.as_str();
        match (message["method"].as_str(), message.get("id")) {
            (Some("session/update"), None) if ours => self.update(&params["update"]),
            (Some("session/request_permission"), Some(id)) => {
                if ours && self.stage != Stage::Stopping {
                    self.question(id, params);
                } else {
                    self.cancelled(id);
                }
            }
            (Some(_), Some(id)) => {
                let error = json!({"code": -32601, "message": "Method not found"});
                self.send(json!({"id": id, "error": error}));
            }
            (None, Some(id)) if *id == self.calls => {
                if let Some(call) = self.call.take() {
                    let result = match message.get("error") {
                        Some(error) => Err(error),
                        None => Ok(&message["result"]),
                    };
                    return self.answered(call, result);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn answered(&mut self, call: Call, result: Result<&Value, &Value>) -> Result<(), String> {
        match (call, result) {
            (Call::Prompt, Ok(result)) => {
                let note = match result["stopReason"].as_str() {
                    Some("cancelled") => "Stopped.",
                    Some("refusal") => "The agent refuses to go on with this message.",
                    Some("max_tokens") => "The answer was cut: it reached its longest length.",
                    Some("max_turn_requests") => "The agent stopped: it has worked long enough.",
                    _ => "",
                };
                self.finish(note);
            }
            (Call::Prompt, Err(error)) => {
                let why = self.words(error);
                self.finish(&why);
            }
            (Call::Initialize, Ok(result)) => {
                if result["protocolVersion"] != 1 {
                    return Err(format!(
                        "{} does not speak version 1 of the Agent Client Protocol.",
                        self.name
                    ));
                }
                let can = &result["agentCapabilities"];
                let has = |name: &str| can["sessionCapabilities"][name].is_object();
                self.can = Can {
                    load: can["loadSession"] == true,
                    resume: has("resume"),
                    system_prompt: has("systemPrompt"),
                };
                self.open();
            }
            (Call::New, Ok(result)) => {
                let id = result["sessionId"].as_str();
                self.id = id.ok_or("The agent did not begin a conversation.")?.into();
                self.enter(Stage::Ready);
            }
            (Call::Continue { again }, Ok(_)) => {
                if !again {
                    self.note("Earlier messages are not shown.");
                }
                self.message = None;
                self.enter(Stage::Ready);
            }
            (Call::Continue { .. }, Err(error)) if error["code"] != SIGN_IN => {
                let why = self.words(error);
                self.drop_questions();
                self.entries.clear();
                self.wholes.clear();
                self.size = 0;
                self.dropped = false;
                self.anew = true;
                self.last = None;
                self.note(&format!(
                    "The last conversation cannot be continued. This is a new one. {why}"
                ));
                self.open();
            }
            (_, Err(error)) => return Err(self.words(error)),
        }
        Ok(())
    }

    fn words(&self, error: &Value) -> String {
        if error["code"] == SIGN_IN {
            return format!("Sign in to {} in a terminal, then start again.", self.name);
        }
        let mut words = error["message"].as_str().unwrap_or("an error").to_string();
        // What helps often stands only here.
        match &error["data"] {
            Value::Null => {}
            Value::String(data) => words += &format!(": {data}"),
            data => words += &format!(": {data}"),
        }
        format!("The agent says: {}", short(&words, 1000))
    }

    /// The work on a message has ended.
    fn finish(&mut self, note: &str) {
        self.drop_questions();
        self.wholes.clear();
        for entry in &mut self.entries {
            if let What::Tool(tool) = &mut entry.what
                && ["pending", "in_progress"].contains(&tool.state.as_str())
            {
                tool.state = "stopped".into();
                entry.page_has = Has::Old;
            }
        }
        if !note.is_empty() {
            self.note(note);
        }
        self.message = None;
        self.enter(Stage::Ready);
    }

    /// The agent has ended.
    pub fn ended(&mut self) {
        self.call = None;
        self.finish("");
        // Nothing can be said to it.
        self.enter(Stage::Starting);
    }

    fn update(&mut self, update: &Value) {
        let loading = matches!(self.call, Some(Call::Continue { .. }));
        let content = || words(&update["content"]);
        let message = update["messageId"].as_str();
        match update["sessionUpdate"].as_str() {
            // What the person just wrote stands there already.
            Some("user_message_chunk") if loading => {
                let text = without_introduction(&content()).to_string();
                self.text(message, text, |text| What::User { text });
            }
            Some("agent_message_chunk") => {
                self.text(message, content(), |text| What::Text { text })
            }
            Some("agent_thought_chunk") => {
                self.text(message, content(), |text| What::Thought { text })
            }
            Some("tool_call" | "tool_call_update") => {
                let Some(id) = update["toolCallId"].as_str() else {
                    return;
                };
                let mut tool = self.known(id);
                self.wholes.remove(id);
                tool.change(update);
                let short = tool.in_short();
                match self.tool(id).map(|entry| entry.n) {
                    Some(n) => {
                        if let Some(what) = self.entry(n) {
                            *what = What::Tool(short.clone());
                        }
                        self.weigh(n);
                    }
                    None => self.add(What::Tool(short.clone())),
                }
                if short != tool && !["completed", "failed"].contains(&tool.state.as_str()) {
                    self.wholes.insert(id.into(), tool);
                }
            }
            Some("plan") => {
                let steps = update["entries"].as_array().into_iter().flatten();
                let word = |step: &Value, name: &str| step[name].as_str().unwrap_or("").to_string();
                let steps = steps
                    .map(|step| Step {
                        text: word(step, "content"),
                        state: word(step, "status"),
                    })
                    .collect();
                // One list for each message of the person.
                let own = self.entries.iter().rev();
                let mut own = own.take_while(|e| !matches!(e.what, What::User { .. }));
                match own
                    .find(|e| matches!(e.what, What::Plan { .. }))
                    .map(|e| e.n)
                {
                    Some(n) => {
                        if let Some(what) = self.entry(n) {
                            *what = What::Plan { steps };
                        }
                        self.weigh(n);
                    }
                    None => self.add(What::Plan { steps }),
                }
            }
            _ => {}
        }
    }

    /// Pieces of one message grow in one entry.
    fn text(&mut self, message: Option<&str>, more: String, new: impl Fn(String) -> What) {
        if more.is_empty() {
            return;
        }
        let same =
            message.is_none() || self.message.is_none() || message == self.message.as_deref();
        self.message = message.map(String::from).or(self.message.take());
        let whole = new(more);
        if let Some(last) = self.entries.back_mut()
            && same
            && std::mem::discriminant(&last.what) == std::mem::discriminant(&whole)
            && let (Some(text), Some(more)) = (last.what.text(), whole.as_text())
            && text.len() < LONG
        {
            text.push_str(more);
            last.size += more.len();
            self.size += more.len();
            self.changed = true;
            self.trim();
        } else {
            self.add(whole);
        }
    }

    fn question(&mut self, id: &Value, params: &Value) {
        let call = &params["toolCall"];
        let name = call["toolCallId"].as_str().unwrap_or_default();
        let mut tool = self.known(name);
        tool.change(call);
        let options = params["options"].as_array().into_iter().flatten();
        let options = options.filter_map(|option| {
            let id = option["optionId"].as_str()?.to_string();
            let name = option["name"].as_str().filter(|n| !n.trim().is_empty());
            let name = name.unwrap_or(&id).to_string();
            Some(Choice { id, name })
        });
        self.questions.push((self.next, id.clone()));
        self.add(What::Question {
            tool,
            options: options.collect(),
            open: true,
            answer: None,
        });
    }

    // The entries

    fn note(&mut self, text: &str) {
        self.add(What::Note { text: text.into() });
    }

    fn add(&mut self, what: What) {
        let n = self.next;
        self.next += 1;
        self.entries.push_back(Entry {
            n,
            what,
            size: 0,
            page_has: Has::Old,
        });
        self.weigh(n);
    }

    fn find(&mut self, n: u64) -> Option<&mut Entry> {
        let first = self.entries.front()?.n;
        self.entries.get_mut(n.checked_sub(first)? as usize)
    }

    /// An entry, to change it. The page gets it again.
    fn entry(&mut self, n: u64) -> Option<&mut What> {
        self.changed = true;
        let entry = self.find(n)?;
        entry.page_has = Has::Old;
        Some(&mut entry.what)
    }

    fn tool(&self, id: &str) -> Option<&Entry> {
        let is = |e: &&Entry| matches!(&e.what, What::Tool(tool) if tool.id == id);
        self.entries.iter().rev().find(is)
    }

    /// What was said about a tool until now.
    fn known(&self, id: &str) -> Tool {
        let entry = self.tool(id).and_then(|e| match &e.what {
            What::Tool(tool) => Some(tool),
            _ => None,
        });
        let known = self.wholes.get(id).or(entry).cloned();
        known.unwrap_or_else(|| Tool::new(id))
    }

    /// Counts the size of an entry again. An open question shows everything,
    /// and pushes nothing out for that.
    fn weigh(&mut self, n: u64) {
        self.changed = true;
        let Some(entry) = self.find(n) else { return };
        let size = match (&entry.what, entry.what.as_text()) {
            (_, Some(text)) => text.len(),
            (What::Question { open: true, .. }, _) => 0,
            _ => serde_json::to_vec(&entry.what).map_or(0, |v| v.len()),
        };
        let size = size + ENTRY;
        let old = std::mem::replace(&mut entry.size, size);
        self.size = self.size + size - old;
        self.trim();
    }

    /// The oldest go, but no open question and not the newest.
    fn trim(&mut self) {
        while self.size > KEEP && self.entries.len() > 1 {
            let first = &self.entries[0];
            if matches!(first.what, What::Question { open: true, .. }) {
                break;
            }
            self.size -= first.size;
            self.entries.pop_front();
            self.dropped = true;
        }
    }

    // To the page

    pub fn tell_past(&mut self, page: &Page) {
        self.anew = true;
        let (head, body) = self.news();
        page.tell(head, &body);
    }

    fn tell(&mut self, page: &Page) -> oneshot::Receiver<()> {
        let (head, body) = self.news();
        page.hand(head, &body)
    }

    /// What the page does not have yet, as a list of entries. One with `more`
    /// goes on with its text.
    fn news(&mut self) -> (Value, Vec<u8>) {
        self.changed = false;
        let anew = std::mem::take(&mut self.anew);
        let mut list = vec![];
        for entry in &mut self.entries {
            let has = if anew { Has::Old } else { entry.page_has };
            let length = entry.what.as_text().map(str::len);
            entry.page_has = length.map_or(Has::All, Has::Text);
            if has == entry.page_has {
                continue;
            }
            list.push(match (has, entry.what.as_text()) {
                (Has::Text(from), Some(text)) => json!({"n": entry.n, "more": text[from..]}),
                _ => json!(entry),
            });
        }
        let head = json!({
            "t": "chat",
            "anew": anew,
            "dropped": self.dropped,
            "first": self.entries.front().map_or(self.next, |e| e.n),
            "stage": self.stage,
            "seconds": self.since.elapsed().as_secs(),
            "last": self.is_new(),
        });
        (head, json!(list).to_string().into_bytes())
    }

    /// It works on a message, unless it only waits for the person.
    pub fn at_work(&self, now: Instant, quiet: Duration) -> bool {
        let silent = now.saturating_duration_since(self.heard) >= quiet;
        matches!(self.stage, Stage::Working | Stage::Stopping)
            && (self.questions.is_empty() || !silent)
    }
}

impl What {
    fn text(&mut self) -> Option<&mut String> {
        match self {
            What::User { text } | What::Text { text } | What::Thought { text } => Some(text),
            _ => None,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            What::User { text } | What::Text { text } | What::Thought { text } => Some(text),
            _ => None,
        }
    }
}

impl Tool {
    fn new(id: &str) -> Self {
        Tool {
            id: id.into(),
            does: "other".into(),
            state: "pending".into(),
            ..Tool::default()
        }
    }

    /// What is kept of it. It says how much it leaves out.
    fn in_short(&self) -> Tool {
        let mut tool = self.clone();
        tool.title = in_part(&tool.title);
        match &mut tool.input {
            Value::Object(fields) => {
                for text in fields.values_mut() {
                    if let Value::String(text) = text {
                        *text = in_part(text);
                    }
                }
            }
            Value::String(text) => *text = in_part(text),
            _ => {}
        }
        for piece in &mut tool.content {
            piece.shorten();
        }
        let rest = json!({"input": tool.input, "files": tool.places, "content": tool.content});
        // Still too much: very many parts.
        if rest.to_string().len() > LONG {
            tool.input = Value::Null;
            tool.places = vec![];
            tool.content = vec![Piece::Text {
                text: in_part(&format!("{rest:#}")),
            }];
        }
        tool
    }

    /// Takes over what an update names.
    fn change(&mut self, update: &Value) {
        for (name, field) in [
            ("title", &mut self.title),
            ("kind", &mut self.does),
            ("status", &mut self.state),
        ] {
            if let Some(text) = update[name].as_str() {
                *field = text.into();
            }
        }
        if !update["rawInput"].is_null() {
            self.input = update["rawInput"].clone();
        }
        if let Some(places) = update["locations"].as_array() {
            let place = |place: &Value| {
                let path = place["path"].as_str()?;
                Some(match place["line"].as_u64() {
                    Some(line) => format!("{path}:{line}"),
                    None => path.into(),
                })
            };
            self.places = places.iter().filter_map(place).collect();
        }
        if let Some(content) = update["content"].as_array() {
            self.content = content.iter().map(Piece::new).collect();
        } else if self.content.is_empty() && !update["rawOutput"].is_null() {
            let text = match &update["rawOutput"] {
                Value::String(text) => text.clone(),
                other => format!("{other:#}"),
            };
            self.content = vec![Piece::Text { text }];
        }
    }
}

impl Piece {
    fn shorten(&mut self) {
        match self {
            Piece::Text { text } => *text = in_part(text),
            Piece::Difference { old, new, .. } => {
                if let Some(old) = old {
                    if old.len() + new.len() > PART {
                        (*old, *new) = what_differs(old, new);
                    }
                    *old = in_part(old);
                }
                *new = in_part(new);
            }
        }
    }

    fn new(piece: &Value) -> Self {
        let text = |name: &str| piece[name].as_str().map(String::from);
        match piece["type"].as_str() {
            Some("diff") => Piece::Difference {
                path: text("path").unwrap_or_default(),
                old: text("oldText"),
                new: text("newText").unwrap_or_default(),
            },
            Some("content") => Piece::Text {
                text: words(&piece["content"]),
            },
            _ => Piece::Text {
                text: format!("[{}]", piece["type"].as_str().unwrap_or("unknown")),
            },
        }
    }
}

/// The start and the end of a long text.
fn in_part(text: &str) -> String {
    if text.len() <= PART {
        return text.into();
    }
    let start = text.floor_char_boundary(PART / 3);
    let end = text.ceil_char_boundary(text.len() - PART / 3);
    format!(
        "{}\n… {} KB are left out here …\n{}",
        &text[..start],
        (end - start).div_ceil(1000),
        &text[end..]
    )
}

/// Both texts without the many lines before and after that are the same.
fn what_differs(old: &str, new: &str) -> (String, String) {
    let (a, b): (Vec<_>, Vec<_>) = (old.split('\n').collect(), new.split('\n').collect());
    let same = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let after = a[same..].iter().rev().zip(b[same..].iter().rev());
    let after = after.take_while(|(a, b)| a == b).count();
    // Two lines stay, and one that says how many do not.
    let less = |count: usize| if count > 3 { count - 2 } else { 0 };
    let (start, end) = (less(same), less(after));
    let part = |lines: &[&str]| {
        let note = |count: usize| (count > 0).then(|| format!("… {count} lines that stay"));
        let middle = lines[start..lines.len() - end].join("\n");
        let parts = [note(start), Some(middle), note(end)];
        parts.into_iter().flatten().collect::<Vec<_>>().join("\n")
    };
    (part(&a), part(&b))
}

/// The text of a piece of content. Of anything else, only what it is.
fn words(content: &Value) -> String {
    let word = |value: &Value| value.as_str().map(String::from);
    let resource = &content["resource"];
    (word(&content["text"]))
        .or_else(|| word(&resource["text"]))
        .or_else(|| word(&resource["uri"]))
        .or_else(|| word(&content["uri"]))
        .or_else(|| Some(format!("[{}]", content["type"].as_str()?)))
        .unwrap_or_default()
}

impl Core {
    /// Tells the page what has changed: at once, then again when it has taken
    /// that and a moment has passed. So a flood of small pieces is no flood
    /// for the page.
    pub(super) fn tell_chat(self: &Arc<Self>, s: &mut State) {
        let run = s.agent.runs;
        let Form::Chat(chat) = &mut s.agent.form else {
            return;
        };
        if !chat.changed || std::mem::replace(&mut chat.telling, true) {
            return;
        }
        let core = self.clone();
        tokio::spawn(async move {
            loop {
                let taken = {
                    let mut s = core.state();
                    let same = s.agent.runs == run;
                    let Form::Chat(chat) = &mut s.agent.form else {
                        return;
                    };
                    if !same {
                        return;
                    }
                    if !chat.changed {
                        chat.telling = false;
                        return;
                    }
                    chat.tell(&core.page)
                };
                let _ = taken.await;
                tokio::time::sleep(PACE).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_secs(60);

    struct Talk {
        chat: Chat,
        sent: mpsc::UnboundedReceiver<Value>,
    }

    impl Talk {
        /// Ready for a message, in the conversation `c`.
        fn new(can: Value) -> Self {
            let mut talk = Talk::starting(None);
            talk.result(json!({"protocolVersion": 1, "agentCapabilities": can}));
            talk.result(json!({"sessionId": "c"}));
            assert_eq!(talk.chat.stage, Stage::Ready);
            talk
        }

        fn starting(last: Option<&str>) -> Self {
            let (to, sent) = mpsc::unbounded_channel();
            let opening = Opening {
                name: "one".into(),
                folder: "/f".into(),
                intro: "INTRO".into(),
                last: last.map(String::from),
                go_on: last.is_some(),
            };
            let chat = Chat::new(to, Pid::INIT, opening);
            Talk { chat, sent }
        }

        fn result(&mut self, result: Value) {
            let id = self.chat.calls;
            self.chat
                .hear(&json!({"id": id, "result": result}))
                .unwrap();
        }

        fn update(&mut self, update: Value) {
            let params = json!({"sessionId": "c", "update": update});
            let message = json!({"method": "session/update", "params": params});
            self.chat.hear(&message).unwrap();
        }

        fn words(&mut self, text: &str) {
            let content = json!({"type": "text", "text": text});
            self.update(json!({"sessionUpdate": "agent_message_chunk", "content": content}));
        }

        fn ask(&mut self, id: u64) {
            let params = json!({
                "sessionId": "c",
                "toolCall": {"toolCallId": "t", "title": "look", "rawInput": {"command": "rm"}},
                "options": [{"optionId": "yes", "name": "Yes", "kind": "allow_once"}],
            });
            let method = "session/request_permission";
            let message = json!({"id": id, "method": method, "params": params});
            self.chat.hear(&message).unwrap();
        }

        /// The last thing that was sent to the agent.
        fn last(&mut self) -> Value {
            let mut last = Value::Null;
            while let Ok(message) = self.sent.try_recv() {
                last = message;
            }
            last
        }

        fn news(&mut self) -> Vec<Value> {
            serde_json::from_slice(&self.chat.news().1).unwrap()
        }
    }

    #[test]
    fn the_introduction_goes_once_and_where_it_can() {
        let mut talk = Talk::new(json!({}));
        assert!(!talk.chat.say("one".into()));
        let prompt = talk.last()["params"]["prompt"].clone();
        assert_eq!(
            (&prompt[0]["text"], &prompt[1]["text"]),
            (&json!("INTRO"), &json!("one"))
        );
        // Nothing waits in a queue.
        talk.chat.say("two".into());
        assert!(talk.last().is_null());
        talk.result(json!({"stopReason": "end_turn"}));
        talk.chat.say("three".into());
        assert_eq!(talk.last()["params"]["prompt"][0]["text"], "three");

        let mut talk = Talk::new(json!({"sessionCapabilities": {"systemPrompt": {}}}));
        assert_eq!(
            talk.last()["params"]["systemPrompt"]["content"][0]["text"],
            "INTRO"
        );
        talk.chat.say("one".into());
        assert_eq!(talk.last()["params"]["prompt"][0]["text"], "one");
    }

    #[test]
    fn only_an_offered_answer_to_an_open_question_counts() {
        let mut talk = Talk::new(json!({}));
        talk.chat.say("go".into());
        talk.ask(9);
        talk.last();
        let question = talk.chat.questions[0].0;
        let answer = |question, option: &str| Act::Answer {
            question,
            option: option.into(),
        };
        talk.chat.act(answer(question, "other"));
        talk.chat.act(answer(question + 1, "yes"));
        assert!(talk.last().is_null());
        talk.chat.act(answer(question, "yes"));
        let sent = talk.last();
        assert_eq!(
            (&sent["id"], &sent["result"]["outcome"]["optionId"]),
            (&json!(9), &json!("yes"))
        );
        talk.chat.act(answer(question, "yes"));
        assert!(talk.last().is_null());

        // Stopping answers what is open, and what still comes.
        for id in [10, 11] {
            talk.ask(id);
            talk.chat.act(Act::Stop);
            let sent = talk.last();
            assert_eq!(
                (&sent["id"], &sent["result"]["outcome"]["outcome"]),
                (&json!(id), &json!("cancelled"))
            );
        }
    }

    #[test]
    fn a_question_that_only_waits_is_no_work() {
        let mut talk = Talk::new(json!({}));
        let later = Instant::now() + Duration::from_secs(61);
        assert!(!talk.chat.at_work(later, QUIET));
        talk.chat.say("go".into());
        assert!(talk.chat.at_work(later, QUIET));
        talk.ask(9);
        assert!(talk.chat.at_work(Instant::now(), QUIET));
        assert!(!talk.chat.at_work(later, QUIET));
    }

    #[test]
    fn the_page_gets_only_what_is_new() {
        let mut talk = Talk::new(json!({}));
        talk.words("a");
        assert_eq!(talk.news(), [json!({"n": 0, "kind": "text", "text": "a"})]);
        talk.words("ü");
        talk.words("c");
        assert_eq!(talk.news(), [json!({"n": 0, "more": "üc"})]);
        assert!(talk.news().is_empty());
        talk.chat.anew = true;
        assert_eq!(talk.news()[0]["text"], "aüc");
    }

    #[test]
    fn the_oldest_go_but_no_open_question() {
        let mut talk = Talk::new(json!({}));
        let much = "x".repeat(LONG);
        for _ in 0..20 {
            talk.words(&much);
        }
        assert!(talk.chat.size <= KEEP);
        assert!(talk.chat.entries[0].n > 0);
        let total: usize = talk.chat.entries.iter().map(|e| e.size).sum();
        assert_eq!(total, talk.chat.size);
        talk.ask(9);
        let question = talk.chat.questions[0].0;
        for _ in 0..20 {
            talk.words(&much);
        }
        assert_eq!(talk.chat.entries[0].n, question);
    }

    #[test]
    fn a_large_result_does_not_push_out_the_rest() {
        let mut talk = Talk::new(json!({}));
        talk.chat.say("first".into());
        talk.words("answer");
        let much = format!("start{}end", "ü".repeat(1_100_000));
        let content = json!([{"type": "content", "content": {"type": "text", "text": much}}]);
        talk.update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "read",
            "rawInput": {"content": much}, "content": content}),
        );
        talk.words("after");
        let news = talk.news();
        assert_eq!(news.len(), 4);
        for text in [&news[2]["input"]["content"], &news[2]["content"][0]["text"]] {
            let text = text.as_str().unwrap();
            assert!(text.len() < LONG && text.contains("KB are left out"));
            assert!(text.starts_with("start") && text.ends_with("end"));
        }
        // A question leaves nothing out, but only while it is open.
        talk.ask(9);
        let news = talk.news();
        assert_eq!(news[0]["tool"]["content"][0]["text"], much);
        assert_eq!(talk.chat.entries.len(), 5);
        let question = talk.chat.questions[0].0;
        let option = "yes".into();
        talk.chat.act(Act::Answer { question, option });
        let news = talk.news();
        assert!(news[0].to_string().len() < LONG);
        assert_eq!(news[0]["answer"], "Yes");
        assert_eq!(talk.chat.entries.len(), 5);
        // Many small parts are as much as a large one.
        let part =
            json!({"type": "content", "content": {"type": "text", "text": "x".repeat(1000)}});
        talk.update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "completed",
            "content": vec![part; 3000]}),
        );
        assert_eq!(talk.chat.entries.len(), 5);
        assert!(talk.news()[0].to_string().len() < LONG);
    }

    #[test]
    fn a_small_change_of_a_large_file_stays_in_sight() {
        let mut talk = Talk::new(json!({}));
        let old = "the same line\n".repeat(100_000);
        let new = format!("{old}new\n{old}");
        talk.update(json!({"sessionUpdate": "tool_call", "toolCallId": "t",
            "content": [{"type": "diff", "path": "/a", "oldText": old.repeat(2), "newText": new}]}));
        let piece = talk.news()[0]["content"][0].clone();
        let (old, new) = (
            piece["old"].as_str().unwrap(),
            piece["new"].as_str().unwrap(),
        );
        assert!(new.contains("\nnew\n") && !old.contains("new") && new.len() < 300);
        assert_eq!(new.matches("lines that stay").count(), 2);
    }

    #[test]
    fn it_says_that_something_was_dropped() {
        let mut talk = Talk::new(json!({}));
        talk.words("a");
        assert_eq!(talk.chat.news().0["dropped"], false);
        for _ in 0..20 {
            talk.words(&"x".repeat(LONG));
        }
        assert_eq!(talk.chat.news().0["dropped"], true);
    }

    #[test]
    fn only_the_introduction_is_left_out_of_old_messages() {
        let intro = crate::core::agent::introduction("/a. b/ade");
        let start = intro.split("Run").next().unwrap();
        for (old, shown) in [
            (intro.clone(), None),
            (format!("{intro}my question"), Some("my question")),
            (format!("{intro}\n\nmy question"), Some("my question")),
            // Whoever wrote this, nothing is lost.
            (format!("{start}x"), Some(&*format!("{start}x"))),
        ] {
            let mut talk = Talk::starting(Some("c"));
            talk.result(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
            let content = json!({"type": "text", "text": old});
            talk.update(json!({"sessionUpdate": "user_message_chunk", "content": content}));
            let news = talk.news();
            assert_eq!(news.first().and_then(|e| e["text"].as_str()), shown);
        }
    }

    #[test]
    fn an_update_changes_only_what_it_names() {
        let mut talk = Talk::new(json!({}));
        talk.update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "look",
            "kind": "execute", "rawInput": {"command": "ls"}}),
        );
        talk.update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "title": null,
            "status": "completed", "locations": [{"path": "/a", "line": 3}]}),
        );
        let news = talk.news();
        assert_eq!(news.len(), 1);
        for (name, value) in [
            ("title", json!("look")),
            ("state", json!("completed")),
            ("places", json!(["/a:3"])),
            ("input", json!({"command": "ls"})),
        ] {
            assert_eq!(news[0][name], value);
        }
    }

    #[test]
    fn a_lost_conversation_gives_a_new_one() {
        let mut talk = Talk::starting(Some("old"));
        talk.result(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
        let sent = talk.last();
        assert_eq!(
            (&sent["method"], &sent["params"]["sessionId"]),
            (&json!("session/load"), &json!("old"))
        );
        let error = json!({"code": -32603, "message": "gone"});
        talk.chat
            .hear(&json!({"id": talk.chat.calls, "error": error}))
            .unwrap();
        assert_eq!(talk.last()["method"], "session/new");
        talk.result(json!({"sessionId": "c"}));
        assert!(talk.news()[0]["text"].as_str().unwrap().contains("gone"));
        assert!(talk.chat.say("hello".into()));
        assert_eq!(talk.chat.last.as_deref(), Some("c"));
    }

    #[test]
    fn other_versions_and_a_missing_sign_in_end_it() {
        let hear = |talk: &mut Talk, answer: Value| {
            let mut message = answer;
            message["id"] = talk.chat.calls.into();
            talk.chat.hear(&message).unwrap_err()
        };
        let mut talk = Talk::starting(None);
        let why = hear(&mut talk, json!({"result": {"protocolVersion": 2}}));
        assert!(why.contains("version 1"), "{why}");
        let mut talk = Talk::starting(None);
        talk.result(json!({"protocolVersion": 1}));
        let why = hear(
            &mut talk,
            json!({"error": {"code": -32000, "message": "x"}}),
        );
        assert!(why.starts_with("Sign in to one"), "{why}");
    }
}
