//! The page that is connected, and its screen.

use crate::lock::{Level, Lock};
use crate::wire::pack;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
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
}

pub struct Page(Lock<Inner>);

impl Page {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Page(Lock::new(Level::Page, Inner::default())))
    }

    pub fn tell(&self, head: Value, body: &[u8]) {
        self.0.lock().tell(&head, body);
    }

    /// For much or for often: the answer comes when the page has taken the
    /// message. Send the next one then. It fails when the page goes, or
    /// another takes over; that one gets a call of `attach`.
    #[allow(dead_code, reason = "for modules to come")]
    pub fn hand(&self, mut head: Value, body: &[u8]) -> oneshot::Receiver<()> {
        let (tell, wait) = oneshot::channel();
        let mut s = self.0.lock();
        if s.open.is_some() {
            s.handed += 1;
            let number = s.handed;
            head["hand"] = number.into();
            s.waiting.insert(number, tell);
            s.tell(&head, body);
        }
        wait
    }

    pub fn is_open(&self) -> bool {
        self.0.lock().open.is_some()
    }

    /// As the page said it last, also when it is gone.
    pub fn screen(&self) -> Option<Screen> {
        self.0.lock().screen.clone()
    }

    /// The screen, if somebody can see it now.
    pub fn watched(&self) -> Option<Screen> {
        let s = self.0.lock();
        s.open.as_ref().and(s.screen.clone())
    }

    /// Takes over from the page before.
    pub(super) fn connect(&self, to: mpsc::Sender<Vec<u8>>, slow: Arc<Notify>) {
        let mut s = self.0.lock();
        s.tell(&json!({"t": "taken"}), &[]);
        s.waiting.clear();
        s.open = Some(Open { to, slow });
    }

    pub(super) fn leave(&self) {
        let mut s = self.0.lock();
        s.open = None;
        s.waiting.clear();
    }

    pub(super) fn set_screen(&self, screen: Screen) {
        self.0.lock().screen = Some(screen);
    }

    pub(super) fn got(&self, number: u64) {
        if let Some(tell) = self.0.lock().waiting.remove(&number) {
            let _ = tell.send(());
        }
    }
}

impl Inner {
    fn tell(&self, head: &Value, body: &[u8]) {
        if let Some(page) = &self.open
            && page.to.try_send(pack(head, body)).is_err()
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
