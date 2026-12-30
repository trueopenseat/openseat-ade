//! What all modules build on: the page, the agent, the items and the
//! questions to the person. It knows no module by name.

mod agent;
mod chat;
mod consent;
mod items;
mod page;
mod terminal;

pub use items::{Items, Top};
pub use page::{PAGE_QUEUE, Page};

use crate::config::Config;
use crate::history::History;
use crate::lock::{Held, Level, Lock};
use crate::module::Module;
use agent::Agent;
use consent::Consents;
use rustix::process::Pid;
use serde::Deserialize;
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{Notify, mpsc};

/// What does not change in a session.
pub struct Setup {
    /// Where the agent works.
    pub folder: PathBuf,
    /// The command `ade`. It stands in the folder of the session, which is
    /// private and goes away at the end.
    pub command: PathBuf,
    pub config: Config,
}

pub struct Core {
    pub setup: Arc<Setup>,
    /// Each module has its own, see `Page`.
    pub page: Arc<Page>,
    modules: Vec<&'static Module>,
    state: Arc<Lock<State>>,
}

pub struct State {
    agent: Agent,
    consents: Consents,
    pub items: Items,
}

/// What the page tells the core.
#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum FromPage {
    Screen(page::Screen),
    /// These two are for the agent, if they do not name a terminal.
    Input {
        term: Option<String>,
        d: String,
    },
    Resize {
        term: Option<String>,
        rows: u16,
        cols: u16,
    },
    Message {
        text: String,
        paste: bool,
    },
    /// The text of a message stands in the terminal, or the person insists.
    Enter,
    Start {
        agent: Option<String>,
        #[serde(default)]
        resume: bool,
        /// The person trusts the folder.
        #[serde(default)]
        trust: bool,
    },
    Stop,
    /// In a conversation without a terminal.
    Chat(chat::Act),
    /// The person's answer to a question.
    Answer {
        what: String,
        allow: bool,
    },
    /// A message of `Page::hand` was taken.
    Got {
        hand: u64,
    },
    Drawn {
        id: u64,
        problems: Vec<String>,
    },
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
}

impl Core {
    pub fn new(
        setup: Setup,
        agent: Option<String>,
        history: &Path,
        modules: Vec<&'static Module>,
    ) -> Arc<Self> {
        let page = Page::new();
        let questions = modules.iter().flat_map(|m| m.questions.iter().copied());
        let dir = setup.command.parent().unwrap_or(&setup.folder).into();
        let history = History::open(history, &setup.folder);
        let state = State {
            agent: Agent::new(agent),
            consents: Consents::new(questions),
            items: Items::new(page.clone(), dir, history),
        };
        Arc::new(Core {
            setup: Arc::new(setup),
            page,
            modules,
            state: Arc::new(Lock::new(Level::Core, state)),
        })
    }

    /// The same core, with a page of its own for a module.
    pub fn for_module(&self) -> Arc<Self> {
        Arc::new(Core {
            setup: self.setup.clone(),
            page: self.page.for_module(),
            modules: self.modules.clone(),
            state: self.state.clone(),
        })
    }

    /// Take it once in a block, and call no module meanwhile.
    #[track_caller]
    pub fn state(&self) -> Held<'_, State> {
        self.state.lock()
    }

    /// A page connects. It gets everything, in place of what it has.
    pub fn attach(&self, to: mpsc::Sender<Vec<u8>>, slow: Arc<Notify>) {
        let mut s = self.state();
        self.page.connect(to, slow);
        self.tell_session(&s);
        s.items.tell_files();
        s.agent.tell_past_again(&self.page);
        s.items.tell_item();
    }

    /// After the modules had their turn.
    pub fn attached(&self) {
        let s = self.state();
        s.items.tell_top();
        s.consents.ask_again(&self.page);
    }

    pub fn detach(&self) {
        self.page.leave();
        self.state().items.give_up();
    }

    pub fn hear(self: &Arc<Self>, message: &Value) {
        let Ok(message) = FromPage::deserialize(message) else {
            return;
        };
        let mut s = self.state();
        match message {
            FromPage::Screen(screen) => self.page.set_screen(screen),
            FromPage::Input { term: None, d } => s.agent.input(d),
            FromPage::Resize {
                term: None,
                rows,
                cols,
            } => self.resize_agent(&mut s, rows, cols),
            FromPage::Input { .. } | FromPage::Resize { .. } => {}
            FromPage::Message { text, paste } => self.say(&mut s, text, paste),
            FromPage::Enter => self.enter(&mut s),
            FromPage::Start {
                agent,
                resume,
                trust,
            } => self.choose(&mut s, agent, resume, trust),
            FromPage::Stop => s.agent.stop(),
            FromPage::Chat(act) => self.act(&mut s, act),
            FromPage::Answer { what, allow } => s.consents.answer(&what, allow),
            FromPage::Got { hand } => self.page.got(hand),
            FromPage::Drawn { id, problems } => s.items.drawn(id, problems),
            FromPage::Go { id } => s.items.go(id),
            FromPage::Get { id } => s.items.get(id),
            FromPage::List => {
                s.items.refresh();
                s.items.tell_history();
            }
            FromPage::Forget { id } => s.items.forget(id),
        }
    }

    pub fn at_work(&self, now: Instant) -> bool {
        self.state().agent.at_work(now)
    }

    pub fn group(&self) -> Option<Pid> {
        self.state().agent.group()
    }
}

/// Writes a file that only this user can read.
pub fn private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn setup() -> Setup {
        Setup {
            folder: "/".into(),
            command: "/tmp/x/ade".into(),
            config: Config::default(),
        }
    }

    /// Without a disk, so that tests share nothing.
    pub const NOWHERE: &str = "/proc/no";

    pub fn core() -> Arc<Core> {
        Core::new(setup(), None, Path::new(NOWHERE), vec![])
    }

    impl Core {
        /// Whether somebody waits for the person.
        pub fn asks(&self) -> bool {
            self.state().consents.waits()
        }

        pub fn agent_size(&self) -> Option<(u16, u16)> {
            self.state().agent.size
        }
    }
}
