//! `ade list`, `ade open` and `ade read`: what was shown and given before.

use crate::client::wrong;
use crate::core::Core;
use crate::history::{Entry, age};
use crate::module::{Asked, Later, Module, Running};
use crate::wire::Answer;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::Instant;

pub static MODULE: Module = Module {
    name: "past",
    commands: &["list", "open", "read"],
    help: "  ade list [WORDS]       what you showed and gave in this session, by name
  ade open NAME          show one of these again
  ade read NAME          print its text, as it was
",
    notes: "Each new item replaces the last; the user can go back and find old ones by name.
list, open and read take --all for earlier sessions in this folder. The user is asked first.
",
    ask,
    questions: &[(
        "history",
        "Let the agent see everything that was shown in this folder, also in earlier sessions?",
    )],
    start: |core| Arc::new(Past(core)),
    ..Module::NONE
};

fn ask(args: &[&str]) -> Asked {
    let (command, args) = (args[0], &args[1..]);
    let all = args.contains(&"--all");
    let words: Vec<&str> = args.iter().copied().filter(|a| *a != "--all").collect();
    if let Some(option) = words.iter().find(|w| w.starts_with("--")) {
        return Err(wrong(&format!("there is no option {option}.")));
    }
    let name = words.join(" ");
    if command != "list" && name.is_empty() {
        return Err(wrong(&format!("use \"ade {command} NAME\".")));
    }
    let key = if command == "list" { "words" } else { "name" };
    Ok((json!({"cmd": command, key: name, "all": all}), vec![]))
}

struct Past(Arc<Core>);

impl Running for Past {
    fn answer(self: Arc<Self>, request: Value, _body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            let text = |key: &str| request[key].as_str().unwrap_or_default();
            let all = request["all"] == true;
            // Earlier sessions are seen only after the person has allowed it.
            if all {
                if let Err(no) = self.0.may("history", until).await {
                    return no;
                }
                self.0.state().items.refresh();
            }
            match text("cmd") {
                "list" => self.list(text("words"), all),
                "open" => self.open(text("name"), all, until).await,
                _ => self.read(text("name"), all),
            }
        })
    }
}

impl Past {
    fn list(&self, words: &str, all: bool) -> Answer {
        const MOST: usize = 100;
        let s = self.0.state();
        let found = s.items.history().find(words, all);
        if found.is_empty() {
            return Answer::new(0, format!("Nothing found{}.", scope(all)));
        }
        let line = |e: &&Entry| {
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

    async fn open(&self, name: &str, all: bool, until: Instant) -> Answer {
        let wait = {
            let mut s = self.0.state();
            let Some(entry) = s.items.history().pick(name, all) else {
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
            s.items.present(id)
        };
        self.0.drawn(wait, vec![], until).await
    }

    fn read(&self, name: &str, all: bool) -> Answer {
        let s = self.0.state();
        let history = s.items.history();
        let Some(entry) = history.pick(name, all) else {
            return missing(name, all);
        };
        let body = history.body(entry.id).unwrap_or_default();
        let first = entry.parts.first().map_or(0, |p| p.len);
        match std::str::from_utf8(body.get(..first).unwrap_or_default()) {
            Ok(text) => Answer::new(0, text),
            Err(_) => Answer::new(1, format!("{} is not text.", entry.title)),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_all_can_be_mixed() {
        assert_eq!(ask(&["open", "--all"]).unwrap_err().0, 2);
        assert_eq!(ask(&["read", "x", "--fast"]).unwrap_err().0, 2);
        let (list, _) = ask(&["list", "a", "--all", "b"]).unwrap();
        assert_eq!(list, json!({"cmd": "list", "words": "a b", "all": true}));
    }
}
