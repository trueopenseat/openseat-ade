//! The command `ade`, which the agent runs.
//!
//! It reads the files itself, so that the limits of the agent's own sandbox
//! hold for everything that is shown or given.

use crate::module::{Failure, Module};
use crate::modules::MODULES;
use crate::wire::{self, Answer, Kind, MAX_REQUEST, Part, VERSION};
use serde_json::Value;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const HELP: &str = "\
ade: talk to the user through the panel beside this chat.

{commands}
{notes}Use the panel for what is faster to see than to read, and fit it to the user's screen.
";

/// Room for the content of a request; a little is left for its first line.
pub const LIMIT: usize = MAX_REQUEST as usize - (1 << 16);

fn help() -> String {
    let all =
        |text: fn(&Module) -> &'static str| MODULES.iter().map(|m| text(m)).collect::<String>();
    HELP.replace("{commands}", &all(|m| m.help))
        .replace("{notes}", &all(|m| m.notes))
}

pub fn run(dir: &Path, args: &[String]) -> u8 {
    let (exit, text) = match request(args) {
        Ok(None) => (0, help()),
        Ok(Some((head, body))) => match send(dir, head, &body) {
            Ok(answer) => (answer.exit, answer.text),
            Err(failure) => failure,
        },
        Err(failure) => failure,
    };
    let text = text.trim_end();
    // A reader that went away is not our failure.
    let _ = if exit == 0 {
        writeln!(std::io::stdout(), "{text}")
    } else {
        // What a console has printed stands for itself.
        let who = if text.starts_with("--- ") {
            ""
        } else {
            "ade: "
        };
        writeln!(std::io::stderr(), "{who}{text}")
    };
    exit
}

/// None if the agent wants the help text.
fn request(args: &[String]) -> Result<Option<(Value, Vec<u8>)>, Failure> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = match args.first() {
        None | Some(&("help" | "--help" | "-h")) => return Ok(None),
        Some(command) => command,
    };
    match MODULES.iter().find(|m| m.commands.contains(command)) {
        Some(module) => (module.ask)(&args).map(Some),
        None => Err(wrong(&format!(
            "there is no command {command:?}. See \"ade help\"."
        ))),
    }
}

// For `ask` of the modules

pub fn wrong(text: &str) -> Failure {
    (2, text.into())
}

pub fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or(path.into(), |n| n.to_string_lossy().into_owned())
}

pub fn read(path: &str) -> Result<Vec<u8>, Failure> {
    let fail = |why: String| (1, format!("cannot read {path}: {why}."));
    let meta = std::fs::metadata(path).map_err(|e| fail(reason(&e)))?;
    if !meta.is_file() {
        return Err(fail("it is not a file".into()));
    }
    if meta.len() > LIMIT as u64 {
        return Err(fail("it is larger than 32 MB".into()));
    }
    std::fs::read(path).map_err(|e| fail(reason(&e)))
}

pub fn reason(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => "there is no such file".into(),
        ErrorKind::PermissionDenied => "it is not allowed".into(),
        _ => e.to_string(),
    }
}

fn kind_of(path: &str) -> (Kind, &'static str) {
    let end = Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match end.as_str() {
        "md" | "markdown" => (Kind::Md, ""),
        "html" | "htm" => (Kind::Html, ""),
        "pdf" => (Kind::Pdf, ""),
        "csv" => (Kind::Csv, ""),
        "mmd" | "mermaid" => (Kind::Mermaid, ""),
        "diff" | "patch" => (Kind::Diff, ""),
        "svg" => (Kind::Image, "image/svg+xml"),
        "png" => (Kind::Image, "image/png"),
        "jpg" | "jpeg" => (Kind::Image, "image/jpeg"),
        "gif" => (Kind::Image, "image/gif"),
        "webp" => (Kind::Image, "image/webp"),
        _ => (Kind::Text, ""),
    }
}

pub fn part(name: &str, path: &str) -> Result<(Part, Vec<u8>), Failure> {
    let data = read(path)?;
    let (kind, mime) = kind_of(path);
    if !matches!(kind, Kind::Pdf | Kind::Image) && std::str::from_utf8(&data).is_err() {
        let name = file_name(path);
        return Err((
            1,
            format!("{name} is not text in UTF-8 and cannot be shown. Use \"ade give {name}\"."),
        ));
    }
    let part = Part {
        name: name.into(),
        kind,
        mime: mime.into(),
        len: data.len(),
    };
    Ok((part, data))
}

const ACK_WAIT: Duration = Duration::from_secs(2);
const ANSWER_WAIT: Duration = Duration::from_secs(40);

fn send(dir: &Path, mut head: Value, body: &[u8]) -> Result<Answer, Failure> {
    let gone = || {
        (
            3,
            "the ADE does not answer. The user has to start it again.".to_string(),
        )
    };
    if !dir.is_dir() {
        return Err(gone());
    }
    head["v"] = VERSION.into();
    let id = crate::random_hex(16);
    let file = |end: &str| dir.join(format!("{id}.{end}"));
    let written = std::fs::write(file("tmp"), wire::pack(&head, body))
        .and_then(|()| std::fs::rename(file("tmp"), file("req")));
    if let Err(e) = written {
        let _ = std::fs::remove_file(file("tmp"));
        return Err(match e.kind() {
            ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => (
                3,
                format!(
                    "this agent may not write to {}. The user can allow it in the agent's settings.",
                    dir.display()
                ),
            ),
            _ => (3, format!("cannot write to {}: {e}.", dir.display())),
        });
    }
    let start = Instant::now();
    let mut seen = false;
    loop {
        if let Ok(data) = std::fs::read(file("ans")) {
            let _ = std::fs::remove_file(file("ans"));
            let _ = std::fs::remove_file(file("ack"));
            return serde_json::from_slice(&data).map_err(|_| gone());
        }
        seen = seen || file("ack").exists();
        if start.elapsed() > if seen { ANSWER_WAIT } else { ACK_WAIT } {
            let _ = std::fs::remove_file(file("req"));
            return Err(gone());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn wrong_use_is_told_apart_from_failure() {
        assert!(request(&args(&["help"])).unwrap().is_none());
        assert_eq!(request(&args(&["dance"])).unwrap_err().0, 2);
        assert_eq!(request(&args(&["show"])).unwrap_err().0, 2);
        let (exit, text) = request(&args(&["show", "/no/such.md"])).unwrap_err();
        assert_eq!((exit, text.contains("no such file")), (1, true));
    }

    #[test]
    fn kinds_follow_the_name() {
        assert_eq!(kind_of("a/B.PDF").0, Kind::Pdf);
        assert_eq!(kind_of("x.svg").1, "image/svg+xml");
        assert_eq!(kind_of("Makefile").0, Kind::Text);
    }
}
