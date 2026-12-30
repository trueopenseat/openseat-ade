//! The agent: which one, its start and end, and what it learns at first.

use super::chat::{Act, Chat, Opening};
use super::page::Page;
use super::terminal::Terminal;
use super::{Core, State};
use crate::config;
use crate::pipe::{self, Pipe};
use crate::term::{Event, Term, end};
use rustix::process::Pid;
use serde_json::json;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an agent that prints nothing still counts as working.
const QUIET: Duration = Duration::from_secs(60);

const INTRO_START: &str =
    "The user watches a panel beside this conversation. The command `ade` shows ";
const INTRO_REST: &str =
    "things there. Run `ade help` once before you start. If `ade` is not found, use ";

/// The path before it is another one at each start.
const INTRO_END: &str = ". This note is from the program, not from the user.";

pub(super) fn introduction(path: &str) -> String {
    format!("{INTRO_START}{INTRO_REST}{path}{INTRO_END}")
}

/// A message from an earlier session without the introduction before it.
pub(super) fn without_introduction(text: &str) -> &str {
    let rest = text.strip_prefix(INTRO_START);
    let rest = rest.and_then(|rest| rest.split_once(INTRO_END));
    rest.map_or(text, |(_, own)| own.trim_start())
}

/// How the person and the agent talk.
pub(super) enum Form {
    Terminal(Terminal),
    Chat(Box<Chat>),
}

impl Default for Form {
    fn default() -> Self {
        Form::Terminal(Terminal::default())
    }
}

#[derive(Default)]
pub(super) struct Agent {
    name: Option<String>,
    pub form: Form,
    /// The room for a terminal in the page.
    pub size: Option<(u16, u16)>,
    /// Each start has a number.
    pub runs: u64,
    running: bool,
    /// When it last printed something.
    printed: Option<Instant>,
    started: bool,
    exit: Option<i32>,
    trouble: Option<String>,
    intro_due: bool,
    /// The person trusts the folder. Only an agent with a chat needs that:
    /// the others ask in their terminal.
    trusted: bool,
    asks_trust: bool,
}

impl Core {
    pub(super) fn tell_session(&self, s: &State) {
        let a = &s.agent;
        let agents = &self.setup.config.agents;
        let agent = a.name.as_ref().and_then(|name| agents.get(name));
        let mut head = json!({
            "t": "session",
            "folder": self.setup.folder.to_string_lossy(),
            "agents": agents.keys().collect::<Vec<_>>(),
            "agent": a.name,
            "state": if a.running { "running" } else if a.started { "ended" } else { "new" },
            "exit": a.exit,
            "trouble": a.trouble,
            "resume": match &a.form {
                Form::Chat(chat) => chat.last.is_some(),
                Form::Terminal(_) => agent.is_some_and(|a| !a.resume.is_empty()),
            },
            "intro": a.intro_due,
            "chat": agent.is_some_and(|a| a.chat.is_some()),
            "trust": a.asks_trust,
        });
        for module in &self.modules {
            for (name, value) in (module.session)(&self.setup) {
                head[name] = value;
            }
        }
        self.page.tell(head, &[]);
    }

    fn intro(&self) -> String {
        introduction(&self.setup.command.to_string_lossy())
    }

    /// The person starts it, perhaps another one than before.
    pub(super) fn choose(
        self: &Arc<Self>,
        s: &mut State,
        name: Option<String>,
        resume: bool,
        trust: bool,
    ) {
        if s.agent.running {
            if let Form::Chat(chat) = &mut s.agent.form
                && resume
            {
                chat.go_on();
                self.tell_chat(s);
            }
            return;
        }
        if trust && s.agent.asks_trust {
            s.agent.trusted = true;
            if let Err(e) = config::change_chats(&self.setup.folder, |c| c.trusted = true) {
                eprintln!("openseat-ade: cannot remember the trust: {e}");
            }
        }
        if let Some(name) = name {
            if !self.setup.config.agents.contains_key(&name) {
                return;
            }
            if let Err(e) = config::remember(&self.setup.folder, &name) {
                eprintln!("openseat-ade: cannot remember the agent: {e}");
            }
            s.agent.name = Some(name);
        }
        self.start(s, resume);
    }

    fn start(self: &Arc<Self>, s: &mut State, resume: bool) {
        let agents = &self.setup.config.agents;
        let Some(agent) = s.agent.name.as_ref().and_then(|name| agents.get(name)) else {
            return;
        };
        let folder = &self.setup.folder;
        let chats = agent.chat.map(|_| config::chats(folder));
        s.agent.trusted |= chats.as_ref().is_some_and(|c| c.trusted);
        s.agent.asks_trust = chats.is_some() && !s.agent.trusted;
        if s.agent.asks_trust {
            s.agent.trouble = None;
            self.tell_session(s);
            return;
        }
        let mut command = agent.command.clone();
        if resume {
            command.extend(agent.resume.iter().cloned());
        }
        let intro = self.intro();
        command.extend(agent.intro.iter().map(|a| a.replace("{intro}", &intro)));

        let mut path = OsString::from(self.setup.command.parent().unwrap_or(folder));
        if let Some(old) = std::env::var_os("PATH") {
            path.push(":");
            path.push(old);
        }
        let mut env = vec![("PATH", path)];
        let a = &mut s.agent;
        a.intro_due = agent.intro.is_empty() && chats.is_none();
        a.runs += 1;
        a.started = true;
        a.exit = None;
        let (run, core) = (a.runs, self.clone());
        let started = if let Some(mut chats) = chats {
            let name = a.name.clone().unwrap_or_default();
            let opening = Opening {
                last: chats.last.remove(&name),
                name,
                folder: folder.to_string_lossy().into(),
                intro,
                go_on: resume,
            };
            a.form = Form::default();
            let events = move |event| core.chat_event(run, event);
            Pipe::start(&command, folder, &env, events).map(|pipe| {
                a.form = Form::Chat(Box::new(Chat::new(pipe.to, pipe.group, opening)));
            })
        } else {
            env.push(("TERM", "xterm-256color".into()));
            env.push(("COLORTERM", "truecolor".into()));
            let size = a.size.unwrap_or((40, 100));
            let events = move |event| core.agent_event(run, event);
            Term::start(&command, folder, &env, size, events).map(|term| {
                a.form = Form::Terminal(Terminal {
                    term: Some(term),
                    redraw: false,
                });
            })
        };
        if started.is_err() && agent.chat.is_some() {
            // The page must not keep the conversation from before.
            let head =
                json!({"t": "chat", "anew": true, "first": 0, "stage": "starting", "seconds": 0});
            self.page.tell(head, b"[]");
        }
        a.running = started.is_ok();
        a.trouble = started.err();
        if a.running {
            a.tell_past(&self.page);
        }
        self.tell_session(s);
    }

    fn agent_event(&self, run: u64, event: Event) {
        let mut s = self.state();
        let a = &mut s.agent;
        if a.runs != run {
            return;
        }
        match event {
            Event::Output(data) => {
                a.printed = Some(Instant::now());
                if let Form::Terminal(Terminal {
                    term: Some(term), ..
                }) = &mut a.form
                {
                    term.keep(&data);
                }
                self.page.tell(json!({"t": "output"}), &data);
            }
            Event::Ended(code) => {
                a.running = false;
                a.exit = code;
                self.tell_session(&s);
            }
        }
    }

    fn chat_event(self: &Arc<Self>, run: u64, event: pipe::Event) {
        let mut s = self.state();
        let a = &mut s.agent;
        let Form::Chat(chat) = &mut a.form else {
            return;
        };
        if a.runs != run {
            return;
        }
        match event {
            // After a trouble only the end counts.
            pipe::Event::Message(message) if a.trouble.is_none() => {
                if let Err(why) = chat.hear(&message) {
                    a.trouble = Some(why);
                    a.stop();
                }
            }
            pipe::Event::Message(_) => {}
            pipe::Event::Ended { code, why } => {
                chat.ended();
                a.running = false;
                a.exit = code;
                a.trouble = a.trouble.take().or(why);
                self.tell_session(&s);
            }
        }
        self.tell_chat(&mut s);
    }

    pub(super) fn act(self: &Arc<Self>, s: &mut State, act: Act) {
        if let Form::Chat(chat) = &mut s.agent.form {
            chat.act(act);
            self.tell_chat(s);
        }
    }

    pub(super) fn resize_agent(self: &Arc<Self>, s: &mut State, rows: u16, cols: u16) {
        s.agent.size = Some((rows.clamp(2, 1000), cols.clamp(2, 1000)));
        // The first agent waits until it is known how much room there is.
        if !s.agent.started && s.agent.name.is_some() {
            if !s.agent.asks_trust {
                self.start(s, false);
            }
            return;
        }
        let size = s.agent.size;
        if let Form::Terminal(terminal) = &mut s.agent.form
            && terminal.resize(size)
        {
            let core = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                let s = core.state();
                if let Form::Terminal(terminal) = &s.agent.form {
                    terminal.fit(s.agent.size);
                }
            });
        }
    }

    pub(super) fn say(self: &Arc<Self>, s: &mut State, text: String, paste: bool) {
        let intro = s.agent.intro_due.then(|| self.intro());
        match &mut s.agent.form {
            Form::Terminal(terminal) => {
                let whole = [intro, Some(text).filter(|t| !t.is_empty())];
                let whole = whole.into_iter().flatten().collect::<Vec<_>>().join("\n\n");
                let typed = terminal.say(&self.page, &whole, paste);
                s.agent.input(typed);
            }
            Form::Chat(chat) => {
                if chat.say(text)
                    && let (Some(name), Some(last)) = (&s.agent.name, &chat.last)
                {
                    let keep = |c: &mut config::Chats| {
                        c.last.insert(name.clone(), last.clone());
                    };
                    if let Err(e) = config::change_chats(&self.setup.folder, keep) {
                        eprintln!("openseat-ade: cannot remember the conversation: {e}");
                    }
                }
                self.tell_chat(s);
            }
        }
    }

    /// The message stands there, so it is sent.
    pub(super) fn enter(&self, s: &mut State) {
        s.agent.input("\r".into());
        if std::mem::take(&mut s.agent.intro_due) {
            self.tell_session(s);
        }
    }
}

impl Agent {
    pub fn new(name: Option<String>) -> Self {
        Agent {
            name,
            ..Agent::default()
        }
    }

    /// For a page that connects.
    pub fn tell_past_again(&mut self, page: &Page) {
        if let Form::Terminal(terminal) = &mut self.form {
            terminal.redraw = true;
        }
        self.tell_past(page);
    }

    fn tell_past(&mut self, page: &Page) {
        match &mut self.form {
            Form::Terminal(terminal) => terminal.tell_past(page),
            Form::Chat(chat) => chat.tell_past(page),
        }
    }

    pub fn input(&self, data: String) {
        if let Form::Terminal(terminal) = &self.form
            && self.running
        {
            terminal.input(data);
        }
    }

    pub fn stop(&self) {
        if let Some(group) = self.group().filter(|_| self.running) {
            tokio::spawn(end(group, Duration::from_secs(5)));
        }
    }

    pub fn group(&self) -> Option<Pid> {
        match &self.form {
            Form::Terminal(terminal) => terminal.term.as_ref().map(Term::group),
            Form::Chat(chat) => Some(chat.group),
        }
    }

    /// An agent that works shows it: it draws its progress.
    pub fn at_work(&self, now: Instant) -> bool {
        let lately = |at| now.saturating_duration_since(at) < QUIET;
        self.running
            && match &self.form {
                Form::Terminal(_) => self.printed.is_some_and(lately),
                Form::Chat(chat) => chat.at_work(now, QUIET),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_agent_is_at_work_while_it_prints() {
        let core = crate::core::tests::core();
        let at_work = |now| core.state().agent.at_work(now);
        assert!(!at_work(Instant::now()));
        core.state().agent.running = true;
        core.agent_event(0, Event::Output(b"x".to_vec()));
        assert!(at_work(Instant::now()));
        assert!(!at_work(Instant::now() + Duration::from_secs(61)));
        core.agent_event(0, Event::Ended(Some(0)));
        assert!(!at_work(Instant::now()));
    }
}
