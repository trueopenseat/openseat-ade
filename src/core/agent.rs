//! The agent: which one, its start and end, and what it learns at first.

use super::terminal::Terminal;
use super::{Core, State};
use crate::config;
use crate::term::{Event, Term, end};
use rustix::process::Pid;
use serde_json::json;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an agent that prints nothing still counts as working.
const QUIET: Duration = Duration::from_secs(60);

const INTRO: &str = "The user watches a panel beside this conversation. The command `ade` shows \
things there. Run `ade help` once before you start. If `ade` is not found, use {path}.";

#[derive(Default)]
pub(super) struct Agent {
    name: Option<String>,
    pub terminal: Terminal,
    runs: u64,
    running: bool,
    /// When it last printed something.
    printed: Option<Instant>,
    started: bool,
    exit: Option<i32>,
    trouble: Option<String>,
    intro_due: bool,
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
            "resume": agent.is_some_and(|a| !a.resume.is_empty()),
            "intro": a.intro_due,
        });
        for module in &self.modules {
            for (name, value) in (module.session)(&self.setup) {
                head[name] = value;
            }
        }
        self.page.tell(head, &[]);
    }

    fn intro(&self) -> String {
        INTRO.replace("{path}", &self.setup.command.to_string_lossy())
    }

    /// The person starts it, perhaps another one than before.
    pub(super) fn choose(self: &Arc<Self>, s: &mut State, name: Option<String>, resume: bool) {
        if s.agent.running {
            return;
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
        let mut command = agent.command.clone();
        if resume {
            command.extend(agent.resume.iter().cloned());
        }
        let intro = self.intro();
        command.extend(agent.intro.iter().map(|a| a.replace("{intro}", &intro)));

        let folder = &self.setup.folder;
        let mut path = OsString::from(self.setup.command.parent().unwrap_or(folder));
        if let Some(old) = std::env::var_os("PATH") {
            path.push(":");
            path.push(old);
        }
        let env = [
            ("PATH", path),
            ("TERM", "xterm-256color".into()),
            ("COLORTERM", "truecolor".into()),
        ];
        let a = &mut s.agent;
        a.intro_due = agent.intro.is_empty();
        a.runs += 1;
        a.started = true;
        a.terminal.redraw = false;
        a.exit = None;
        let (run, core) = (a.runs, self.clone());
        let size = a.terminal.size.unwrap_or((40, 100));
        match Term::start(&command, folder, &env, size, move |event| {
            core.agent_event(run, event)
        }) {
            Ok(term) => {
                a.terminal.term = Some(term);
                a.running = true;
                a.trouble = None;
                self.page.tell(json!({"t": "output", "past": true}), &[]);
            }
            Err(why) => {
                a.running = false;
                a.trouble = Some(why);
            }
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
                if let Some(term) = &mut a.terminal.term {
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

    pub(super) fn resize_agent(self: &Arc<Self>, s: &mut State, rows: u16, cols: u16) {
        s.agent.terminal.size = Some((rows.clamp(2, 1000), cols.clamp(2, 1000)));
        // The first agent waits until it is known how much room there is.
        if !s.agent.started && s.agent.name.is_some() {
            self.start(s, false);
        } else if s.agent.terminal.resize() {
            let core = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                core.state().agent.terminal.fit();
            });
        }
    }

    pub(super) fn say(&self, s: &State, text: String, paste: bool) {
        let intro = s.agent.intro_due.then(|| self.intro());
        let whole = [intro, Some(text).filter(|t| !t.is_empty())];
        let whole = whole.into_iter().flatten().collect::<Vec<_>>().join("\n\n");
        s.agent
            .input(s.agent.terminal.say(&self.page, &whole, paste));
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

    pub fn input(&self, data: String) {
        if self.running {
            self.terminal.input(data);
        }
    }

    pub fn stop(&self) {
        if let Some(group) = self.group().filter(|_| self.running) {
            tokio::spawn(end(group, Duration::from_secs(5)));
        }
    }

    pub fn group(&self) -> Option<Pid> {
        self.terminal.term.as_ref().map(Term::group)
    }

    /// An agent that works shows it: it draws its progress.
    pub fn at_work(&self, now: Instant) -> bool {
        let lately = |at| now.saturating_duration_since(at) < QUIET;
        self.running && self.printed.is_some_and(lately)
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
