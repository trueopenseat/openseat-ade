//! The page that is connected, and its screen.

use crate::lock::{Level, Lock};
use crate::wire::pack;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::ThreadId;
use tokio::sync::{Notify, mpsc, oneshot};

/// How many messages may wait for a slow page before it is dropped. It then
/// connects again and gets everything anew.
pub const PAGE_QUEUE: usize = 512;

#[derive(Clone, Debug, Deserialize)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub touch: bool,
    pub panel_width: u32,
    pub panel_height: u32,
    pub visible: bool,
}

struct Open {
    to: mpsc::Sender<Vec<u8>>,
    /// Tells the connection that a message was lost and it has to close.
    slow: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    open: Option<Open>,
    screen: Option<Screen>,
    handed: u64,
    /// Messages whose arrival somebody waits for.
    waiting: BTreeMap<u64, oneshot::Sender<()>>,
    /// The thread that connects the page. It calls `attach` of each module.
    connects: Option<ThreadId>,
    /// For each module: what it said since the page came, while it has not had
    /// its turn there. Nothing here means that it had.
    early: Vec<Option<Vec<Early>>>,
}

struct Early {
    message: Vec<u8>,
    handed: Option<u64>,
}

/// The page, for the core or for one module. What a module says before its
/// `attach` is kept back: `attach` sends everything, and that comes first.
pub struct Page {
    inner: Arc<Lock<Inner>>,
    module: Option<usize>,
}

impl Page {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Page {
            inner: Arc::new(Lock::new(Level::Page, Inner::default())),
            module: None,
        })
    }

    pub(super) fn for_module(&self) -> Arc<Self> {
        let mut s = self.inner.lock();
        s.early.push(None);
        Arc::new(Page {
            inner: self.inner.clone(),
            module: Some(s.early.len() - 1),
        })
    }

    pub fn tell(&self, head: Value, body: &[u8]) {
        self.send(&mut self.inner.lock(), &head, body, None);
    }

    fn send(&self, s: &mut Inner, head: &Value, body: &[u8], handed: Option<u64>) {
        if s.open.is_none() {
            return;
        }
        let message = pack(head, body);
        if let Some(early) = self.module.and_then(|m| s.early[m].as_mut()) {
            if s.connects != Some(std::thread::current().id()) {
                early.push(Early { message, handed });
                return;
            }
            // Its `attach` speaks, and knows all that was said until now.
            let old = self.module.and_then(|m| s.early[m].take());
            for number in old.into_iter().flatten().filter_map(|e| e.handed) {
                s.waiting.remove(&number);
            }
        }
        s.send(message);
    }

    /// The module had its turn. If it had nothing to say there, what it said
    /// before goes out now.
    pub fn open(&self) {
        let mut s = self.inner.lock();
        let early = self.module.and_then(|m| s.early[m].take());
        for early in early.into_iter().flatten() {
            s.send(early.message);
        }
    }

    /// For much or for often: the answer comes when the page has taken the
    /// message. Send the next one then. It fails when the page goes, or
    /// another takes over; that one gets a call of `attach`.
    #[allow(dead_code, reason = "for modules to come")]
    pub fn hand(&self, mut head: Value, body: &[u8]) -> oneshot::Receiver<()> {
        let (tell, wait) = oneshot::channel();
        let mut s = self.inner.lock();
        if s.open.is_some() {
            s.handed += 1;
            let number = s.handed;
            head["hand"] = number.into();
            s.waiting.insert(number, tell);
            self.send(&mut s, &head, body, Some(number));
        }
        wait
    }

    pub fn is_open(&self) -> bool {
        self.inner.lock().open.is_some()
    }

    /// As the page said it last, also when it is gone.
    pub fn screen(&self) -> Option<Screen> {
        self.inner.lock().screen.clone()
    }

    /// The screen, if somebody can see it now.
    pub fn watched(&self) -> Option<Screen> {
        let s = self.inner.lock();
        s.open.as_ref().and(s.screen.clone())
    }

    /// Takes over from the page before.
    pub(super) fn connect(&self, to: mpsc::Sender<Vec<u8>>, slow: Arc<Notify>) {
        let mut s = self.inner.lock();
        s.send(pack(&json!({"t": "taken"}), &[]));
        s.waiting.clear();
        s.connects = Some(std::thread::current().id());
        s.early.fill_with(|| Some(vec![]));
        s.open = Some(Open { to, slow });
    }

    pub(super) fn leave(&self) {
        let mut s = self.inner.lock();
        s.open = None;
        s.waiting.clear();
    }

    pub(super) fn set_screen(&self, screen: Screen) {
        self.inner.lock().screen = Some(screen);
    }

    pub(super) fn got(&self, number: u64) {
        if let Some(tell) = self.inner.lock().waiting.remove(&number) {
            let _ = tell.send(());
        }
    }
}

impl Inner {
    fn send(&self, message: Vec<u8>) {
        if let Some(page) = &self.open
            && page.to.try_send(message).is_err()
        {
            page.slow.notify_one();
        }
    }
}

impl Screen {
    pub fn line(&self) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_handed_message_is_answered_or_given_up() {
        let page = Page::new();
        assert!(page.hand(json!({}), &[]).await.is_err());

        let (to, mut from) = mpsc::channel(PAGE_QUEUE);
        page.connect(to, Arc::default());
        let first = page.hand(json!({"t": "x"}), b"body");
        let message = String::from_utf8(from.recv().await.unwrap()).unwrap();
        assert_eq!(message, "{\"hand\":1,\"t\":\"x\"}\nbody");
        page.got(7);
        page.got(1);
        assert!(first.await.is_ok());

        // Another page takes over without a word from the first.
        let second = page.hand(json!({}), &[]);
        let (to, _from) = mpsc::channel(PAGE_QUEUE);
        page.connect(to, Arc::default());
        assert!(second.await.is_err());
        let third = page.hand(json!({}), &[]);
        page.leave();
        assert!(third.await.is_err());
    }
}
