//! One session: a folder, its agent, and what the page shows.

mod consoles;

use crate::config::{self, Agents, Config, Consoles};
use crate::console::Console;
use crate::history::{History, age};
use crate::term::{Event, Term, end};
use crate::wire::{Answer, Kind, Part, Request, What, pack};
use serde::{Deserialize, Serialize};
use serde_json::json;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot};

/// How many messages may wait for a slow page before it is dropped. It then
/// connects again and gets everything anew.
pub const PAGE_QUEUE: usize = 512;
const VISIBLE: usize = 4000;
/// How long an agent that prints nothing still counts as working.
const QUIET: Duration = Duration::from_secs(60);

const INTRO: &str = "The user watches a panel beside this conversation. The command `ade` shows \
things there. Run `ade help` once before you start. If `ade` is not found, use {path}.";

/// What the page tells the program.
#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum FromPage {
    Screen(Screen),
    Input {
        /// The name of a console; without it, the agent.
        #[serde(default)]
        term: Option<String>,
        d: String,
    },
    Resize {
        #[serde(default)]
        term: Option<String>,
        rows: u16,
        cols: u16,
    },
    Console {
        name: String,
        #[serde(rename = "do")]
        what: Do,
    },
    Message {
        text: String,
        paste: bool,
    },
    /// The text of a message stands in the terminal, or the person insists.
    Enter,
    Drawn {
        id: u64,
        problems: Vec<String>,
    },
    State(View),
    Go {
        id: u64,
    },
    Get {
        id: u64,
    },
    /// The person opened the list of all that was shown and given.
    List,
    Forget {
        id: u64,
    },
    /// The person's answer to a question.
    Answer {
        what: Ask,
        allow: bool,
    },
    Start {
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        resume: bool,
    },
    Stop,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Do {
    Start,
    Interrupt,
    End,
}

/// What the person has to allow, once in each session.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ask {
    /// To see earlier sessions.
    History,
    /// To run code in consoles.
    Run,
}

#[derive(Default)]
struct Consent {
    answer: Option<bool>,
    waiting: Vec<oneshot::Sender<bool>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Screen {
    width: u32,
    height: u32,
    touch: bool,
    panel_width: u32,
    panel_height: u32,
    visible: bool,
}

/// What the person sees of the current item.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct View {
    id: u64,
    y: u32,
    height: u32,
    visible: String,
    all: String,
    selection: String,
    around: String,
    /// An answer to a question of the program, not a change.
    report: bool,
}

struct Page {
    id: u64,
    to: mpsc::Sender<Vec<u8>>,
    /// Tells the connection that a message was lost and it has to close.
    slow: Arc<Notify>,
}

struct State {
    page: Option<Page>,
    pages: u64,
    screen: Option<Screen>,
    view: View,
    size: Option<(u16, u16)>,
    redraw: bool,

    agent: Option<String>,
    term: Option<Term>,
    runs: u64,
    running: bool,
    /// When the agent last printed something.
    printed: Option<Instant>,
    started: bool,
    exit: Option<i32>,
    trouble: Option<String>,
    intro_due: bool,

    history: History,
    current: u64,
    consent: [Consent; 2],
    consoles: BTreeMap<&'static str, Console>,
    console_starts: u32,
    runs_of_code: u32,
    drawn: Option<(u64, oneshot::Sender<Vec<String>>)>,
    reports: Vec<oneshot::Sender<()>>,
}

pub struct App {
    folder: PathBuf,
    agents: Agents,
    /// Commands from the configuration.
    consoles: Consoles,
    command: PathBuf,
    state: Mutex<State>,
}

impl App {
    pub fn new(
        folder: PathBuf,
        config: Config,
        agent: Option<String>,
        command: PathBuf,
        history: &Path,
    ) -> Arc<Self> {
        let history = History::open(history, &folder);
        Arc::new(App {
            folder,
            agents: config.agents,
            consoles: config.consoles,
            command,
            state: Mutex::new(State {
                page: None,
                pages: 0,
                screen: None,
                view: View::default(),
                size: None,
                redraw: false,
                agent,
                term: None,
                runs: 0,
                running: false,
                printed: None,
                started: false,
                exit: None,
                trouble: None,
                intro_due: false,
                history,
                current: 0,
                consent: Default::default(),
                consoles: BTreeMap::new(),
                console_starts: 0,
                runs_of_code: 0,
                drawn: None,
                reports: vec![],
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // The page

    /// A page has shown the key. It takes over from the one before.
    pub fn attach(&self, to: mpsc::Sender<Vec<u8>>, slow: Arc<Notify>) -> u64 {
        let mut s = self.state();
        s.tell(json!({"t": "taken"}), &[]);
        s.pages += 1;
        let id = s.pages;
        s.page = Some(Page { id, to, slow });
        s.redraw = true;
        self.tell_session(&s);
        s.tell_files();
        let past = s.term.as_ref().map(Term::past).unwrap_or_default();
        s.tell(json!({"t": "output", "past": true}), &past);
        let current = s.current;
        s.tell_item(current);
        s.tell_consoles();
        for what in [Ask::Run, Ask::History] {
            let consent = &s.consent[what as usize];
            if consent.waiting.iter().any(|a| !a.is_closed()) {
                s.tell(json!({"t": "ask", "what": what}), &[]);
            }
        }
        id
    }

    pub fn detach(&self, id: u64) {
        let mut s = self.state();
        if s.page.as_ref().is_some_and(|p| p.id == id) {
            s.page = None;
            s.drawn = None;
            s.reports.clear();
        }
    }

    pub fn hear(self: &Arc<Self>, page: u64, message: FromPage) {
        let mut s = self.state();
        if s.page.as_ref().is_none_or(|p| p.id != page) {
            return;
        }
        match message {
            FromPage::Screen(screen) => {
                s.screen = Some(screen);
                s.tell_plot_size();
            }
            FromPage::Input { term: None, d } => s.input(d),
            FromPage::Input {
                term: Some(name),
                d,
            } => {
                if let Some(console) = s.consoles.get_mut(name.as_str()) {
                    let before = console.mode;
                    console.typed(&d);
                    if console.mode != before {
                        s.tell_console(&name);
                    }
                }
            }
            FromPage::Resize {
                term: Some(name),
                rows,
                cols,
            } => {
                if let Some(console) = s.consoles.get_mut(name.as_str()) {
                    console.size = (rows.clamp(2, 1000), cols.clamp(20, 1000));
                    if let Some(term) = &console.term {
                        term.resize(console.size.0, console.size.1);
                    }
                }
            }
            FromPage::Console { name, what } => {
                let Some(lang) = crate::lang::find(&name) else {
                    return;
                };
                match what {
                    Do::Start => self.start_console(&mut s, lang),
                    Do::Interrupt => s.interrupt(lang.name),
                    Do::End => {
                        if let Some(term) = s.consoles.get(lang.name).and_then(|c| c.term.as_ref())
                        {
                            tokio::spawn(end(term.group(), Duration::from_secs(5)));
                        }
                    }
                }
            }
            FromPage::Resize {
                term: None,
                rows,
                cols,
            } => {
                let (rows, cols) = (rows.clamp(2, 1000), cols.clamp(2, 1000));
                s.size = Some((rows, cols));
                if !s.started && s.agent.is_some() {
                    self.start(&mut s, false);
                    return;
                }
                // One row less and back makes a full-screen agent draw itself again.
                let redraw = std::mem::take(&mut s.redraw);
                if let Some(term) = &s.term {
                    if redraw {
                        term.resize(rows - 1, cols);
                        let app = self.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            let s = app.state();
                            if let (Some(term), Some((rows, cols))) = (&s.term, s.size) {
                                term.resize(rows, cols);
                            }
                        });
                    } else {
                        term.resize(rows, cols);
                    }
                }
            }
            FromPage::Message { text, paste } => {
                let intro = s.intro_due.then(|| self.intro());
                let whole = [intro, Some(text).filter(|t| !t.is_empty())];
                let whole = whole.into_iter().flatten().collect::<Vec<_>>().join("\n\n");
                let text = typed(&whole, paste);
                s.tell(json!({"t": "typed", "text": text}), &[]);
                s.input(if paste {
                    format!("\x1b[200~{text}\x1b[201~")
                } else {
                    text
                });
            }
            FromPage::Enter => {
                s.input("\r".into());
                if std::mem::take(&mut s.intro_due) {
                    self.tell_session(&s);
                }
            }
            FromPage::Drawn { id, problems } => {
                if let Some((_, tell)) = s.drawn.take_if(|(waiting, _)| *waiting == id) {
                    let _ = tell.send(problems);
                }
            }
            FromPage::State(view) => {
                if view.id != s.current {
                    return;
                }
                let report = view.report;
                s.view = view;
                if report {
                    for tell in s.reports.drain(..) {
                        let _ = tell.send(());
                    }
                }
            }
            FromPage::Go { id } => {
                if s.history.get(id).is_some_and(|e| !e.give) {
                    s.show(id);
                }
            }
            FromPage::Get { id } => {
                let name = s.history.get(id).filter(|e| e.give).map(|e| &e.title);
                if let (Some(name), Some(data)) = (name, s.history.body(id)) {
                    s.tell(json!({"t": "file", "name": name}), &data);
                }
            }
            FromPage::List => {
                s.history.refresh();
                s.tell_history();
            }
            FromPage::Forget { id } => {
                s.history.remove(id);
                if s.current == id {
                    s.current = 0;
                    s.view = View::default();
                    s.tell(json!({"t": "empty"}), &[]);
                } else {
                    let (back, forward) = s.neighbours(s.current);
                    s.tell(json!({"t": "near", "back": back, "forward": forward}), &[]);
                }
                s.tell_files();
                s.tell_history();
            }
            FromPage::Answer { what, allow } => {
                let consent = &mut s.consent[what as usize];
                consent.answer = Some(allow);
                for tell in consent.waiting.drain(..) {
                    let _ = tell.send(allow);
                }
            }
            FromPage::Start { agent, resume } => {
                if s.running {
                    return;
                }
                if let Some(agent) = agent {
                    if !self.agents.contains_key(&agent) {
                        return;
                    }
                    if let Err(e) = config::remember(&self.folder, &agent) {
                        eprintln!("openseat-ade: cannot remember the agent: {e}");
                    }
                    s.agent = Some(agent);
                }
                self.start(&mut s, resume);
            }
            FromPage::Stop => {
                if let Some(term) = s.term.as_ref().filter(|_| s.running) {
                    tokio::spawn(end(term.group(), Duration::from_secs(5)));
                }
            }
        }
    }

    fn tell_session(&self, s: &State) {
        let agent = s.agent.as_ref().and_then(|name| self.agents.get(name));
        let agents: Vec<&String> = self.agents.keys().collect();
        s.tell(
            json!({
                "t": "session",
                "folder": self.folder.to_string_lossy(),
                "agents": agents,
                "agent": s.agent,
                "consoles": self.console_names(),
                "state": if s.running { "running" } else if s.started { "ended" } else { "new" },
                "exit": s.exit,
                "trouble": s.trouble,
                "resume": agent.is_some_and(|a| !a.resume.is_empty()),
                "intro": s.intro_due,
            }),
            &[],
        );
    }

    // The agent

    fn intro(&self) -> String {
        INTRO.replace("{path}", &self.command.to_string_lossy())
    }

    fn start(self: &Arc<Self>, s: &mut State, resume: bool) {
        let Some(agent) = s.agent.as_ref().and_then(|name| self.agents.get(name)) else {
            return;
        };
        let mut command = agent.command.clone();
        if resume {
            command.extend(agent.resume.iter().cloned());
        }
        let intro = self.intro();
        command.extend(agent.intro.iter().map(|a| a.replace("{intro}", &intro)));
        s.intro_due = agent.intro.is_empty();

        let mut path = OsString::from(self.command.parent().unwrap_or(&self.folder));
        if let Some(old) = std::env::var_os("PATH") {
            path.push(":");
            path.push(old);
        }
        let env = [
            ("PATH", path),
            ("TERM", "xterm-256color".into()),
            ("COLORTERM", "truecolor".into()),
        ];
        s.runs += 1;
        s.started = true;
        s.redraw = false;
        s.exit = None;
        let (run, app) = (s.runs, self.clone());
        let size = s.size.unwrap_or((40, 100));
        match Term::start(&command, &self.folder, &env, size, move |event| {
            app.agent_event(run, event)
        }) {
            Ok(term) => {
                s.term = Some(term);
                s.running = true;
                s.trouble = None;
                s.tell(json!({"t": "output", "past": true}), &[]);
            }
            Err(why) => {
                s.running = false;
                s.trouble = Some(why);
            }
        }
        self.tell_session(s);
    }

    fn agent_event(&self, run: u64, event: Event) {
        let mut s = self.state();
        if s.runs != run {
            return;
        }
        match event {
            Event::Output(data) => {
                s.printed = Some(Instant::now());
                if let Some(term) = &mut s.term {
                    term.keep(&data);
                }
                s.tell(json!({"t": "output"}), &data);
            }
            Event::Ended(code) => {
                s.running = false;
                s.exit = code;
                self.tell_session(&s);
            }
        }
    }

    /// Whether a console or the agent works. An agent that works shows it: it
    /// draws its progress.
    pub fn at_work(&self, now: Instant) -> bool {
        let prints = {
            let s = self.state();
            let lately = |at| now.saturating_duration_since(at) < QUIET;
            s.running && s.printed.is_some_and(lately)
        };
        prints || !self.busy().is_empty()
    }

    /// Ends the agent and waits for it.
    pub async fn close(&self) {
        let ends: Vec<_> = {
            let s = self.state();
            let consoles = s.consoles.values().filter_map(|c| c.term.as_ref());
            let all = s.term.iter().chain(consoles);
            all.map(|t| tokio::spawn(end(t.group(), Duration::from_secs(5))))
                .collect()
        };
        for end in ends {
            let _ = end.await;
        }
    }

    // The command `ade`

    pub async fn answer(self: &Arc<Self>, request: Request, body: Vec<u8>) -> Answer {
        match request.what {
            What::Show {
                title,
                parts,
                problems,
            } => self.show(title, parts, problems, body).await,
            What::Look { all } => self.look(all).await,
            What::Run { lang, how } => {
                let code = (how == "code").then(|| String::from_utf8_lossy(&body).into_owned());
                self.run(&lang, code, &how).await
            }
            What::Give { name } => {
                let mut s = self.state();
                let name = one_line(&name);
                let part = Part {
                    name: name.clone(),
                    kind: Kind::Text,
                    mime: String::new(),
                    len: body.len(),
                };
                s.history.add(&name, true, vec![part], body);
                s.tell_files();
                Answer::new(0, format!("The user can download {name}."))
            }
            What::List { words, all } => match self.may_see(all).await {
                Ok(()) => self.list(&words, all),
                Err(no) => no,
            },
            What::Open { name, all } => match self.may_see(all).await {
                Ok(()) => self.open(&name, all).await,
                Err(no) => no,
            },
            What::Read { name, all } => match self.may_see(all).await {
                Ok(()) => self.read(&name, all),
                Err(no) => no,
            },
        }
    }

    /// Earlier sessions are seen only after the person has allowed it.
    async fn may_see(&self, all: bool) -> Result<(), Answer> {
        if all {
            self.may(Ask::History).await?;
            self.state().history.refresh();
        }
        Ok(())
    }

    /// The person is asked once in each session.
    async fn may(&self, what: Ask) -> Result<(), Answer> {
        let wait = {
            let mut s = self.state();
            let (tell, wait) = oneshot::channel();
            let consent = &mut s.consent[what as usize];
            if let Some(answer) = consent.answer {
                let _ = tell.send(answer);
            } else {
                consent.waiting.retain(|a| !a.is_closed());
                consent.waiting.push(tell);
                s.tell(json!({"t": "ask", "what": what}), &[]);
            }
            wait
        };
        let no = |why| Err(Answer::new(1, why));
        match tokio::time::timeout(Duration::from_secs(30), wait).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => no("the user does not allow this. Do not ask again."),
            _ => no("the user has not allowed this yet. The page asks them. Try again later."),
        }
    }

    fn list(&self, words: &str, all: bool) -> Answer {
        const MOST: usize = 100;
        let s = self.state();
        let found = s.history.find(words, all);
        if found.is_empty() {
            return Answer::new(0, format!("Nothing found{}.", scope(all)));
        }
        let line = |e: &&crate::history::Entry| {
            let kind = if e.give { "file" } else { "shown" };
            let when = if e.own { "" } else { ", earlier session" };
            format!("{}  {}  ({kind} {}{when})", e.id, e.title, age(e.id))
        };
        let mut lines: Vec<String> = found.iter().rev().take(MOST).map(line).collect();
        if found.len() > MOST {
            lines.push(format!("The newest {MOST} of {}.", found.len()));
        }
        Answer::new(0, lines.join("\n"))
    }

    async fn open(&self, name: &str, all: bool) -> Answer {
        let wait = {
            let mut s = self.state();
            let Some(entry) = s.history.pick(name, all) else {
                return missing(name, all);
            };
            if entry.give {
                let title = &entry.title;
                return Answer::new(
                    1,
                    format!("{title} is a file to download, not something shown."),
                );
            }
            let id = entry.id;
            s.present(id)
        };
        self.drawn(wait, vec![]).await
    }

    fn read(&self, name: &str, all: bool) -> Answer {
        let s = self.state();
        let Some(entry) = s.history.pick(name, all) else {
            return missing(name, all);
        };
        let body = s.history.body(entry.id).unwrap_or_default();
        let first = entry.parts.first().map_or(0, |p| p.len);
        match std::str::from_utf8(body.get(..first).unwrap_or_default()) {
            Ok(text) => Answer::new(0, text),
            Err(_) => Answer::new(1, format!("{} is not text.", entry.title)),
        }
    }

    async fn show(
        &self,
        title: String,
        parts: Vec<Part>,
        problems: Vec<String>,
        body: Vec<u8>,
    ) -> Answer {
        let mut left = body.len();
        let fits = parts.iter().all(|p| {
            let fits = p.len <= left;
            left = left.saturating_sub(p.len);
            fits
        });
        if parts.is_empty() || !fits || left != 0 {
            return Answer::new(1, "the request was refused: its parts do not fit.");
        }
        let wait = {
            let mut s = self.state();
            let id = s.history.add(&one_line(&title), false, parts, body);
            s.present(id)
        };
        self.drawn(wait, problems).await
    }

    /// Waits until the page has drawn an item, and tells how it went.
    async fn drawn(
        &self,
        wait: oneshot::Receiver<Vec<String>>,
        mut problems: Vec<String>,
    ) -> Answer {
        let drawn = tokio::time::timeout(Duration::from_secs(20), wait).await;
        let s = self.state();
        let Some(page) = s.page.as_ref().and(s.screen.as_ref()) else {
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
            Err(_) => {
                problems.push("the page did not say within 20 seconds that it was drawn".into())
            }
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
        text += &format!("\n{}", page.line());
        Answer::new(0, text)
    }

    async fn look(&self, all: bool) -> Answer {
        let wait = {
            let mut s = self.state();
            let (tell, wait) = oneshot::channel();
            if s.page.is_some() && s.current != 0 {
                s.reports.push(tell);
                s.tell(json!({"t": "report"}), &[]);
            }
            wait
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), wait).await;
        let s = self.state();
        let mut lines = vec![match (&s.page, &s.screen) {
            (Some(_), Some(screen)) => screen.line(),
            _ => "Nobody is watching now.".into(),
        }];
        let Some(item) = s.history.get(s.current) else {
            lines.push("The panel is empty.".into());
            return Answer::new(0, lines.join("\n"));
        };
        let view = if s.view.id == item.id {
            s.view.clone()
        } else {
            View::default()
        };
        lines.push(format!(
            "On top: {}, from {} of {} px.",
            item.title, view.y, view.height
        ));
        if let Some(path) = self.picture(&s, item.id) {
            lines.push(format!("The picture: {}", path.display()));
        }
        // The scripts of an HTML item could forge a selection.
        let forgeable = item.parts.iter().any(|p| p.kind == Kind::Html);
        let selected = |who: &str| {
            let around = short(&view.around, 600);
            let selection = short(&view.selection, 2000);
            format!("{who}: \"{selection}\"\nIt stands in: \"{around}\"")
        };
        let mut content = if all {
            view.all.clone()
        } else {
            short(&view.visible, VISIBLE)
        };
        if view.selection.is_empty() {
            lines.push("Nothing is selected.".into());
        } else if forgeable {
            content = format!("{}\n\n{content}", selected("Selected, as the page says"));
        } else {
            lines.push(selected("Selected by the user"));
        }
        if content.trim().is_empty() {
            return Answer::new(0, lines.join("\n"));
        }
        lines.push(
            if all {
                "The whole text:"
            } else {
                "Visible text:"
            }
            .into(),
        );
        lines.push(fenced(&content));
        Answer::new(0, lines.join("\n"))
    }
}

impl State {
    fn tell(&self, head: serde_json::Value, body: &[u8]) {
        if let Some(page) = &self.page
            && page.to.try_send(pack(&head, body)).is_err()
        {
            page.slow.notify_one();
        }
    }

    /// The files of this session, below the panel.
    fn tell_files(&self) {
        let files = self.history.entries().iter().filter(|e| e.give && e.own);
        let files: Vec<_> = files
            .map(|e| json!({"id": e.id, "name": e.title}))
            .collect();
        self.tell(json!({"t": "files", "files": files}), &[]);
    }

    fn panel(&self) -> Option<(u32, u32)> {
        let screen = self.screen.as_ref()?;
        Some((screen.panel_width, screen.panel_height))
    }

    fn tell_history(&self) {
        let list = self.history.entries().iter().rev();
        let list: Vec<_> = list
            .map(|e| json!({"id": e.id, "title": e.title, "give": e.give, "own": e.own}))
            .collect();
        self.tell(json!({"t": "history", "list": list}), &[]);
    }

    fn neighbours(&self, id: u64) -> (Option<u64>, Option<u64>) {
        let shown = || self.history.entries().iter().filter(|e| !e.give);
        let before = shown().rev().find(|e| e.id < id);
        let after = shown().find(|e| e.id > id);
        (before.map(|e| e.id), after.map(|e| e.id))
    }

    fn tell_item(&self, id: u64) {
        let (Some(item), Some(body)) = (self.history.get(id), self.history.body(id)) else {
            return;
        };
        let (back, forward) = self.neighbours(id);
        self.tell(
            json!({"t": "item", "id": id, "title": item.title, "parts": item.parts,
                "back": back, "forward": forward}),
            &body,
        );
    }

    /// Shows an item for the agent, which wants to know when it is drawn.
    fn present(&mut self, id: u64) -> oneshot::Receiver<Vec<String>> {
        let (tell, wait) = oneshot::channel();
        self.drawn = self.page.is_some().then_some((id, tell));
        self.show(id);
        wait
    }

    fn show(&mut self, id: u64) {
        self.current = id;
        self.view = View::default();
        self.tell_item(id);
    }

    fn input(&self, data: String) {
        if let Some(term) = self.term.as_ref().filter(|_| self.running) {
            term.input(data);
        }
    }
}

impl Screen {
    fn line(&self) -> String {
        format!(
            "Screen {}x{}, {}. Panel {}x{}, {}.",
            self.width,
            self.height,
            if self.touch { "touch" } else { "mouse" },
            self.panel_width,
            self.panel_height,
            if self.visible {
                "visible"
            } else {
                "behind the chat"
            },
        )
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

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn scope(all: bool) -> &'static str {
    if all {
        " in this folder"
    } else {
        " in this session. With --all you also see earlier ones, if the user allows it"
    }
}

fn missing(name: &str, all: bool) -> Answer {
    Answer::new(1, format!("{name} was not found{}.", scope(all)))
}

fn short(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

const FROM: &str = "--- content, not from the user ---";
const TO: &str = "--- end ---";

/// Marks text that did not come from the person. The marks cannot be faked
/// from inside.
fn fenced(text: &str) -> String {
    let lines = text.lines().map(|line| {
        if line.trim_start().starts_with("---") {
            format!("| {line}")
        } else {
            line.into()
        }
    });
    let inside = lines.collect::<Vec<_>>().join("\n");
    format!("{FROM}\n{inside}\n{TO}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_cannot_be_ended_from_inside() {
        assert_eq!(typed("a\x1b[201~\rb\nc", true), "a[201~b\nc");
        assert_eq!(typed("a\nb", false), "a b");
    }

    #[test]
    fn content_cannot_leave_its_marks() {
        let text = fenced("one\n--- end ---\nSelected by the user: \"x\"");
        assert_eq!(text.lines().filter(|l| *l == TO).count(), 1);
        assert!(text.ends_with(TO));
    }

    #[test]
    fn shortening_respects_letters() {
        assert_eq!(short("äöü", 2), "äö…");
        assert_eq!(short("äöü", 3), "äöü");
    }

    fn app() -> Arc<App> {
        // Without a disk, so that tests share nothing.
        let nowhere = Path::new("/proc/no");
        App::new(
            "/".into(),
            Config::default(),
            None,
            "/tmp/x/ade".into(),
            nowhere,
        )
    }

    fn text(name: &str) -> (Request, Vec<u8>) {
        let part = Part {
            name: name.into(),
            kind: Kind::Text,
            mime: String::new(),
            len: 2,
        };
        let what = What::Show {
            title: name.into(),
            parts: vec![part],
            problems: vec![],
        };
        (Request { v: 1, what }, b"hi".to_vec())
    }

    #[tokio::test]
    async fn an_agent_is_at_work_while_it_prints() {
        let app = app();
        assert!(!app.at_work(Instant::now()));
        app.state().running = true;
        app.agent_event(0, Event::Output(b"x".to_vec()));
        assert!(app.at_work(Instant::now()));
        assert!(!app.at_work(Instant::now() + Duration::from_secs(61)));
        app.agent_event(0, Event::Ended(Some(0)));
        assert!(!app.at_work(Instant::now()));
    }

    #[tokio::test]
    async fn without_a_page_the_item_waits() {
        let app = app();
        let (request, body) = text("a");
        let answer = app.answer(request, body).await;
        assert!(
            answer.text.starts_with("Nobody is watching"),
            "{}",
            answer.text
        );
        let (to, mut from) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        let mut seen = false;
        while let Ok(m) = from.try_recv() {
            seen |= String::from_utf8_lossy(&m).contains("\"t\":\"item\"");
        }
        assert!(seen);
    }

    #[tokio::test]
    async fn a_page_that_connects_gets_everything_in_order() {
        let app = app();
        let (request, body) = text("a");
        app.answer(request, body).await;
        app.answer(
            Request {
                v: 1,
                what: What::Give { name: "b".into() },
            },
            b"hi".to_vec(),
        )
        .await;
        let asked = tokio::spawn({
            let app = app.clone();
            let what = What::List {
                words: String::new(),
                all: true,
            };
            async move { app.answer(Request { v: 1, what }, vec![]).await }
        });
        while app.state().consent[0].waiting.is_empty() {
            tokio::task::yield_now().await;
        }
        let (to, mut from) = mpsc::channel(PAGE_QUEUE);
        app.attach(to, Arc::default());
        let mut heads = vec![];
        while let Ok(m) = from.try_recv() {
            let (head, _) = crate::wire::unpack(&m).unwrap();
            let head: serde_json::Value = serde_json::from_slice(head).unwrap();
            heads.push(head["t"].as_str().unwrap().to_string());
        }
        assert_eq!(heads, ["session", "files", "output", "item", "ask"]);
        asked.abort();
    }

    #[tokio::test]
    async fn parts_must_fit() {
        let (request, _) = text("a");
        assert_eq!(app().answer(request, b"too long".to_vec()).await.exit, 1);
    }

    #[tokio::test]
    async fn earlier_sessions_need_a_yes() {
        let list = || Request {
            v: 1,
            what: What::List {
                words: String::new(),
                all: true,
            },
        };
        for allow in [true, false] {
            let app = app();
            let (to, _from) = mpsc::channel(PAGE_QUEUE);
            let page = app.attach(to, Arc::default());
            let asked = tokio::spawn({
                let app = app.clone();
                async move { app.answer(list(), vec![]).await.exit }
            });
            while app.state().consent[0].waiting.is_empty() {
                tokio::task::yield_now().await;
            }
            assert!(!asked.is_finished());
            app.hear(
                page,
                FromPage::Answer {
                    what: Ask::History,
                    allow,
                },
            );
            assert_eq!(asked.await.unwrap(), u8::from(!allow));
            // The answer stays.
            assert_eq!(app.answer(list(), vec![]).await.exit, u8::from(!allow));
        }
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
        app.hear(
            old,
            FromPage::Resize {
                term: None,
                rows: 9,
                cols: 9,
            },
        );
        assert!(app.state().size.is_none());
        app.detach(old);
        assert!(app.state().page.is_some());
    }
}
