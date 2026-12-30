//! `ade show`: a file or a difference in the panel.

use crate::client::{LIMIT, file_name, part, read, reason, wrong};
use crate::core::Core;
use crate::module::{Asked, Later, Module, Running};
use crate::text::one_line;
use crate::wire::{Answer, Kind, Part};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tokio::time::Instant;

pub static MODULE: Module = Module {
    name: "show",
    commands: &["show"],
    help: "  ade show FILE          show a file: .md .html .pdf .svg .png .jpg .csv .mmd (Mermaid) .diff, or text
  ade show PAGE DATA...  show a .html file that gets the bytes of other files: await ade.data(\"NAME\")
  ade show --diff [ARG]  show \"git diff ARG\"
",
    notes: "A .md file can mix parts: ```mermaid and ```diff blocks are drawn, ![](file.pdf) embeds a file.
.html may use its own scripts but cannot load anything. Put everything into the file.
For large data try WebGPU, else draw on a 2D canvas. Say in the canvas's aria-label what you drew:
\"ade look\" shows it.
",
    ask,
    start: |core| Arc::new(Show(core)),
    ..Module::NONE
};

fn ask(args: &[&str]) -> Asked {
    match args[1..] {
        ["--diff", ref rest @ ..] => diff(rest),
        [file] if !file.starts_with("--") => show(file),
        [page, ref data @ ..] if !page.starts_with("--") => with_data(page, data),
        _ => Err(wrong("use \"ade show FILE\" or \"ade show --diff\".")),
    }
}

/// `problems` are files inside that could not be read, with the reason.
fn request(title: String, parts: Vec<Part>, problems: Vec<String>) -> Value {
    json!({"cmd": "show", "title": title, "parts": parts, "problems": problems})
}

fn show(path: &str) -> Asked {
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
                    if body.len() + data.len() > LIMIT {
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
    Ok((request(title, parts, problems), body))
}

/// The page asks for its data by the name of the file, without its folder.
fn with_data(page: &str, files: &[&str]) -> Asked {
    let (mut main, mut body) = part(page, page)?;
    if main.kind != Kind::Html {
        return Err(wrong("only a .html page takes data."));
    }
    main.name = file_name(page);
    let mut parts = vec![main];
    for path in files {
        let name = file_name(path);
        if parts[1..].iter().any(|p| p.name == name) {
            return Err(wrong(&format!("two files are named {name}.")));
        }
        let data = read(path)?;
        if body.len() + data.len() > LIMIT {
            return Err((1, "together the files are over 32 MB.".into()));
        }
        parts.push(Part {
            name,
            kind: Kind::Data,
            mime: String::new(),
            len: data.len(),
        });
        body.extend(data);
    }
    Ok((request(file_name(page), parts, vec![]), body))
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

fn diff(args: &[&str]) -> Asked {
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
    if data.len() > LIMIT {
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
    Ok((request(title, vec![part], vec![]), data))
}

#[derive(Deserialize)]
struct Request {
    title: String,
    parts: Vec<Part>,
    #[serde(default)]
    problems: Vec<String>,
}

struct Show(Arc<Core>);

impl Running for Show {
    fn answer(self: Arc<Self>, request: Value, body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            let request: Request = match serde_json::from_value(request) {
                Ok(request) => request,
                Err(e) => return Answer::new(1, format!("the request was refused: {e}.")),
            };
            let mut left = body.len();
            let fits = request.parts.iter().all(|p| {
                let fits = p.len <= left;
                left = left.saturating_sub(p.len);
                fits
            });
            if request.parts.is_empty() || !fits || left != 0 {
                return Answer::new(1, "the request was refused: its parts do not fit.");
            }
            let wait = {
                let items = &mut self.0.state().items;
                let id = items.add(&one_line(&request.title), false, request.parts, body);
                items.present(id)
            };
            self.0.drawn(wait, request.problems, until).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_embedded_files_once_and_only_outside_of_code() {
        let text = "![a](one.pdf) and ![](two.png \"title\") ![](<my file.csv>)\n\
                    ```\n![](no.png)\n```\n![](one.pdf) ![](https://example.org/x.png) ![](data:x)";
        assert_eq!(embedded(text), ["one.pdf", "two.png", "my file.csv"]);
    }
}
