//! Questions to the person, asked once in each session.

use super::Core;
use super::page::Page;
use crate::wire::Answer;
use serde_json::json;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

struct Consent {
    name: &'static str,
    /// What the person reads.
    text: &'static str,
    answer: Option<bool>,
    waiting: Vec<oneshot::Sender<bool>>,
}

impl Consent {
    fn ask(&self, page: &Page) {
        page.tell(
            json!({"t": "ask", "what": self.name, "text": self.text}),
            &[],
        );
    }
}

/// Only what a module has declared can be asked and answered.
pub(super) struct Consents(Vec<Consent>);

impl Consents {
    pub fn new(questions: impl Iterator<Item = (&'static str, &'static str)>) -> Self {
        let consent = |(name, text)| Consent {
            name,
            text,
            answer: None,
            waiting: vec![],
        };
        Consents(questions.map(consent).collect())
    }

    /// The questions that still wait, for a page that connects.
    pub fn ask_again(&self, page: &Page) {
        for consent in &self.0 {
            if consent.waiting.iter().any(|a| !a.is_closed()) {
                consent.ask(page);
            }
        }
    }

    pub fn answer(&mut self, name: &str, allow: bool) {
        let Some(consent) = self.0.iter_mut().find(|c| c.name == name) else {
            return;
        };
        consent.answer = Some(allow);
        for tell in consent.waiting.drain(..) {
            let _ = tell.send(allow);
        }
    }

    #[cfg(test)]
    pub fn waits(&self) -> bool {
        self.0.iter().any(|c| !c.waiting.is_empty())
    }
}

impl Core {
    /// Whether the person allows it. Waits up to 30 seconds for the answer,
    /// and not beyond `until`.
    pub async fn may(&self, question: &str, until: Instant) -> Result<(), Answer> {
        let wait = {
            let mut s = self.state();
            let (tell, wait) = oneshot::channel();
            let consent = s.consents.0.iter_mut().find(|c| c.name == question);
            let consent = consent.expect("a module has declared the question");
            if let Some(answer) = consent.answer {
                let _ = tell.send(answer);
            } else {
                consent.waiting.retain(|a| !a.is_closed());
                consent.waiting.push(tell);
                consent.ask(&self.page);
            }
            wait
        };
        let no = |why| Err(Answer::new(1, why));
        let until = until.min(Instant::now() + Duration::from_secs(30));
        match tokio::time::timeout_at(until, wait).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => no("the user does not allow this. Do not ask again."),
            _ => no("the user has not allowed this yet. The page asks them. Try again later."),
        }
    }
}
