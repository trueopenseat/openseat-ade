//! The command `ade`, which the agent runs.
//!
//! It reads the files itself, so that the limits of the agent's own sandbox
//! hold for everything that is shown or given.

use crate::wire::{self, Answer, Kind, MAX_REQUEST, Part, Request, VERSION, What};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

pub const HELP: &str = "\
ade: talk to the user through the panel beside this chat.

  ade show FILE          show a file: .md .html .pdf .svg .png .jpg .csv .mmd (Mermaid) .diff, or text
  ade show --diff [ARG]  show \"git diff ARG\"
  ade look [--all]       what the user sees now: screen, visible text, what they selected
  ade run LANG CODE      run code in the console that the user sees and types in too.
                         \"-\" instead of CODE reads it from standard input. LANG: {langs}
  ade run LANG           what happened there since you last looked, also what the user typed
  ade run LANG --all     the whole output of your last code, if it was cut
  ade run LANG --stop    interrupt it
  ade give FILE          give the user a file to download
  ade list [WORDS]       what you showed and gave in this session, by name
  ade open NAME          show one of these again
  ade read NAME          print its text, as it was

A .md file can mix parts: ```mermaid and ```diff blocks are drawn, ![](file.pdf) embeds a file.
.html may use its own scripts but cannot load anything. Put everything into the file.
Consoles start in the project folder. Variables stay. Plots, pages and widgets appear in the panel by
themselves, tables with View(x) in R and view(x) in Python and Elixir.
Each new item replaces the last; the user can go back and find old ones by name.
list, open and read take --all for earlier sessions in this folder. The user is asked first.
Use the panel for what is faster to see than to read, and fit it to the user's screen.
";

/// Exit codes: 0 done, 1 did not work, 2 wrong use, 3 the ADE does not answer.
type Failure = (u8, String);

pub fn run(dir: &Path, args: &[String]) -> u8 {
    let (exit, text) = match request(args) {
        Ok(None) => {
            let langs: Vec<_> = crate::lang::LANGS.iter().map(|l| l.name).collect();
            (0, HELP.replace("{langs}", &langs.join(", ")))
        }
        Ok(Some((what, body))) => match send(dir, what, &body) {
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

fn request(args: &[String]) -> Result<Option<(What, Vec<u8>)>, Failure> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [] | ["help" | "--help" | "-h", ..] => Ok(None),
        ["show", "--diff", ref rest @ ..] => diff(rest).map(Some),
        ["show", file] if !file.starts_with("--") => show(file).map(Some),
        ["look"] => Ok(Some((What::Look { all: false }, vec![]))),
        ["look", "--all"] => Ok(Some((What::Look { all: true }, vec![]))),
        ["give", file] => {
            let name = file_name(file);
            Ok(Some((What::Give { name }, read(file)?)))
        }
        ["run", lang, ref rest @ ..] => run_code(lang, rest).map(Some),
        ["run"] => Err(wrong("use \"ade run LANG CODE\".")),
        ["show", ..] => Err(wrong("use \"ade show FILE\" or \"ade show --diff\".")),
        ["look", ..] => Err(wrong("use \"ade look\" or \"ade look --all\".")),
        ["give", ..] => Err(wrong("use \"ade give FILE\", with one file.")),
        [command @ ("list" | "open" | "read"), ref rest @ ..] => past(command, rest),
        [other, ..] => Err(wrong(&format!(
            "there is no command {other:?}. See \"ade help\"."
        ))),
    }
}

fn past(command: &str, args: &[&str]) -> Result<Option<(What, Vec<u8>)>, Failure> {
    let all = args.contains(&"--all");
    let words: Vec<&str> = args.iter().copied().filter(|a| *a != "--all").collect();
    if let Some(option) = words.iter().find(|w| w.starts_with("--")) {
        return Err(wrong(&format!("there is no option {option}.")));
    }
    let name = words.join(" ");
    let what = match command {
        "list" => What::List { words: name, all },
        _ if name.is_empty() => return Err(wrong(&format!("use \"ade {command} NAME\"."))),
        "open" => What::Open { name, all },
        _ => What::Read { name, all },
    };
    Ok(Some((what, vec![])))
}

fn run_code(lang: &str, args: &[&str]) -> Result<(What, Vec<u8>), Failure> {
    if crate::lang::find(lang).is_none() {
        let known: Vec<_> = crate::lang::LANGS.iter().map(|l| l.name).collect();
        let text = format!("there is no console {lang:?}, only {}.", known.join(", "));
        return Err(wrong(&text));
    }
    let (how, code) = match args {
        [] => ("news", String::new()),
        ["--all"] => ("all", String::new()),
        ["--stop"] => ("stop", String::new()),
        ["-"] => {
            let code = std::io::read_to_string(std::io::stdin());
            (
                "code",
                code.map_err(|e| (1, format!("cannot read the code: {e}.")))?,
            )
        }
        words => ("code", words.join(" ")),
    };
    let (lang, how) = (lang.into(), how.into());
    Ok((What::Run { lang, how }, code.into_bytes()))
}

fn wrong(text: &str) -> Failure {
    (2, text.into())
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or(path.into(), |n| n.to_string_lossy().into_owned())
}

fn read(path: &str) -> Result<Vec<u8>, Failure> {
    let fail = |why: String| (1, format!("cannot read {path}: {why}."));
    let meta = std::fs::metadata(path).map_err(|e| fail(reason(&e)))?;
    if !meta.is_file() {
        return Err(fail("it is not a file".into()));
    }
    // A little room for the first line of the request.
    if meta.len() > MAX_REQUEST - (1 << 16) {
        return Err(fail("it is larger than 32 MB".into()));
    }
    std::fs::read(path).map_err(|e| fail(reason(&e)))
}

fn reason(e: &std::io::Error) -> String {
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

fn part(name: &str, path: &str) -> Result<(Part, Vec<u8>), Failure> {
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

fn show(path: &str) -> Result<(What, Vec<u8>), Failure> {
    let (main, mut body) = part(path, path)?;
    let mut parts = vec![main];
    let mut problems = vec![];
    if parts[0].kind == Kind::Md {
        let text = String::from_utf8_lossy(&body).into_owned();
        let dir = Path::new(path).parent().unwrap_or(Path::new(""));
        for name in embedded(&text) {
            let file = dir.join(&name);
            match part(&name, &file.to_string_lossy()) {
                Ok((mut p, data)) => {
                    if body.len() + data.len() > MAX_REQUEST as usize - (1 << 16) {
                        problems.push(format!("{name}: together the files are over 32 MB"));
                        continue;
                    }
                    // A page inside a page would need its own files again.
                    if p.kind == Kind::Md {
                        p.kind = Kind::Text;
                    }
                    parts.push(p);
                    body.extend(data);
                }
                Err((_, why)) => problems.push(why),
            }
        }
    }
    let title = file_name(path);
    Ok((
        What::Show {
            title,
            parts,
            problems,
        },
        body,
    ))
}

/// The local files that a Markdown text embeds with `![…](file)`.
fn embedded(text: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let start = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| start.starts_with(m));
        match (fence, mark) {
            (None, Some(m)) => fence = Some(m),
            (Some(open), Some(m)) if open == m => fence = None,
            _ => {}
        }
        if fence.is_some() || mark.is_some() {
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find("![") {
            rest = &rest[at + 2..];
            let Some(open) = rest.find("](") else { break };
            rest = &rest[open + 2..];
            let Some(close) = rest.find(')') else { break };
            let inside = rest[..close].trim();
            let name = match inside.strip_prefix('<').and_then(|s| s.split_once('>')) {
                Some((name, _)) => name,
                None => inside.split_whitespace().next().unwrap_or(""),
            };
            let scheme = name.contains("://") || name.starts_with("data:");
            if !name.is_empty() && !scheme && !found.iter().any(|f| f == name) {
                found.push(name.into());
            }
            rest = &rest[close + 1..];
        }
    }
    found
}

fn diff(args: &[&str]) -> Result<(What, Vec<u8>), Failure> {
    let out = std::process::Command::new("git")
        .args(["--no-pager", "diff", "--no-color", "--no-ext-diff"])
        .args(args)
        .output()
        .map_err(|e| (1, format!("cannot run git: {}.", reason(&e))))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err((1, format!("git diff failed: {}", why.trim())));
    }
    if out.stdout.is_empty() {
        return Err((
            1,
            "git diff is empty, nothing was shown. New files appear after \"git add -N FILE\", \
             staged changes with \"ade show --diff --staged\"."
                .into(),
        ));
    }
    let data = String::from_utf8_lossy(&out.stdout)
        .into_owned()
        .into_bytes();
    if data.len() as u64 > MAX_REQUEST - (1 << 16) {
        return Err((
            1,
            "the difference is larger than 32 MB. Name fewer files.".into(),
        ));
    }
    let title = ["git diff", &args.join(" ")].join(" ").trim().to_string();
    let part = Part {
        name: title.clone(),
        kind: Kind::Diff,
        mime: String::new(),
        len: data.len(),
    };
    Ok((
        What::Show {
            title,
            parts: vec![part],
            problems: vec![],
        },
        data,
    ))
}

const ACK_WAIT: Duration = Duration::from_secs(2);
const ANSWER_WAIT: Duration = Duration::from_secs(40);

fn send(dir: &Path, what: What, body: &[u8]) -> Result<Answer, Failure> {
    let gone = || {
        (
            3,
            "the ADE does not answer. The user has to start it again.".to_string(),
        )
    };
    if !dir.is_dir() {
        return Err(gone());
    }
    let head = serde_json::to_value(Request { v: VERSION, what }).map_err(|_| gone())?;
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
    fn finds_embedded_files_once_and_only_outside_of_code() {
        let text = "![a](one.pdf) and ![](two.png \"title\") ![](<my file.csv>)\n\
                    ```\n![](no.png)\n```\n![](one.pdf) ![](https://example.org/x.png) ![](data:x)";
        assert_eq!(embedded(text), ["one.pdf", "two.png", "my file.csv"]);
    }

    #[test]
    fn wrong_use_is_told_apart_from_failure() {
        assert!(request(&args(&["help"])).unwrap().is_none());
        assert_eq!(request(&args(&["dance"])).unwrap_err().0, 2);
        assert_eq!(request(&args(&["show"])).unwrap_err().0, 2);
        assert_eq!(request(&args(&["open", "--all"])).unwrap_err().0, 2);
        let list = request(&args(&["list", "a", "--all", "b"]))
            .unwrap()
            .unwrap()
            .0;
        assert!(matches!(list, What::List { words, all: true } if words == "a b"));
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
