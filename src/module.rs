//! What a module is. The README tells how to add one.
//!
//! A module never uses another module. What two of them need belongs to the
//! core.

use crate::core::{Core, Setup};
use crate::wire::Answer;
use rustix::process::Pid;
use serde_json::{Map, Value};
use std::pin::Pin;
use std::sync::Arc;
use tokio::time::Instant;

/// Exit code and reason: 1 did not work, 2 wrong use, 3 the ADE does not answer.
pub type Failure = (u8, String);
/// A request, with its command as `cmd`, and the content that goes along.
pub type Asked = Result<(Value, Vec<u8>), Failure>;
pub type Later<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub struct Module {
    /// Also the name of its files in `web`.
    pub name: &'static str,

    // In the process of `ade`, without a session
    /// First words after `ade`.
    pub commands: &'static [&'static str],
    /// Its lines in the list of `ade help`.
    pub help: &'static str,
    /// Its lines in the text below the list.
    pub notes: &'static str,
    /// Makes a request from the words after `ade`. Files are read here, so
    /// that the limits of the agent's own sandbox hold.
    pub ask: fn(&[&str]) -> Asked,

    // In the program
    /// The types `t` of messages from the page that it wants.
    pub hears: &'static [&'static str],
    /// Questions for `Core::may`: a name, and what the person reads.
    pub questions: &'static [(&'static str, &'static str)],
    /// What it adds to the message `session`.
    pub session: fn(&Setup) -> Map<String, Value>,
    pub start: fn(Arc<Core>) -> Arc<dyn Running>,

    // In the browser. What is empty is left out.
    /// A JavaScript module for the page.
    pub script: &'static str,
    pub style: &'static str,
    /// A script for the locked frame, after `frame.js`.
    pub frame: &'static str,
}

impl Module {
    /// Does nothing. A module names only what it has.
    pub const NONE: Module = Module {
        name: "",
        commands: &[],
        help: "",
        notes: "",
        ask: |_| Err((2, "this is no command.".into())),
        hears: &[],
        questions: &[],
        session: |_| Map::new(),
        start: |_| Arc::new(()),
        script: "",
        style: "",
        frame: "",
    };
}

/// A module in a session. Its state stands in one `Lock` of `Level::Module`.
///
/// Change the state and tell the page under the same lock. Then `attach`,
/// which takes it too, loses nothing.
pub trait Running: Send + Sync {
    /// A page has connected and knows nothing yet: send it everything. This
    /// can come without `detach` for the page before.
    /// What the module tells before this is sent after it, but is dropped if
    /// this tells anything: then this must send all that still matters.
    fn attach(&self) {}

    fn detach(&self) {}

    /// Must not wait: nothing else is heard from the page meanwhile.
    fn hear(self: Arc<Self>, _message: Value) {}

    /// Answers one of its commands. `ade` is gone after `until`.
    fn answer(self: Arc<Self>, _request: Value, _body: Vec<u8>, _until: Instant) -> Later<Answer> {
        Box::pin(async { Answer::new(1, "this command has no answer.") })
    }

    /// For `ade look`, while its view is on top.
    fn look(self: Arc<Self>, _all: bool) -> Later<String> {
        Box::pin(async { String::new() })
    }

    /// What is at work, by title. Ctrl-C asks then, and the Studio waits.
    fn busy(&self) -> Vec<&'static str> {
        vec![]
    }

    /// Process groups that end with the program.
    fn groups(&self) -> Vec<Pid> {
        vec![]
    }
}

/// For a module without a state.
impl Running for () {}
