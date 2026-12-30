//! The configuration file and the agent remembered for each folder.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// One command-line agent. Only `command` is needed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub command: Vec<String>,
    /// Arguments that hand over the introduction; `{intro}` stands for its text.
    #[serde(default)]
    pub intro: Vec<String>,
    /// Arguments that continue the last conversation.
    #[serde(default)]
    pub resume: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    agent: BTreeMap<String, Agent>,
    #[serde(default)]
    console: BTreeMap<String, Own>,
}

/// Another command for a console.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Own {
    command: Vec<String>,
}

pub type Agents = BTreeMap<String, Agent>;
pub type Consoles = BTreeMap<String, Vec<String>>;

#[derive(Debug, Default)]
pub struct Config {
    pub agents: Agents,
    pub consoles: Consoles,
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn built_in() -> Agents {
    let plain = |command: &str| Agent {
        command: words(&[command]),
        intro: vec![],
        resume: vec![],
    };
    BTreeMap::from([
        (
            "claude".into(),
            Agent {
                command: words(&["claude"]),
                intro: words(&["--append-system-prompt", "{intro}"]),
                resume: words(&["--continue"]),
            },
        ),
        ("codex".into(), plain("codex")),
        ("gemini".into(), plain("gemini")),
        ("opencode".into(), plain("opencode")),
    ])
}

/// Reads the configuration. Built-in agents are left out when they are not installed;
/// the person's own always stay, so that a mistake in them shows.
pub fn read(file: Option<&Path>) -> Result<Config, String> {
    let (path, named) = match file {
        Some(path) => (path.to_path_buf(), true),
        None => (
            base("XDG_CONFIG_HOME", ".config").join("config.toml"),
            false,
        ),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !named => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let own = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut all = built_in();
    all.retain(|_, agent| installed(&agent.command[0]));
    all.extend(own.agents);
    Ok(Config {
        agents: all,
        consoles: own.consoles,
    })
}

fn parse(text: &str) -> Result<Config, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    for (name, agent) in &file.agent {
        if agent.command.first().is_none_or(|c| c.is_empty()) {
            return Err(format!("agent.{name}: command is empty"));
        }
    }
    for (name, own) in &file.console {
        if crate::lang::find(name).is_none() {
            let known: Vec<&str> = crate::lang::LANGS.iter().map(|l| l.name).collect();
            return Err(format!(
                "console.{name}: there are only {}",
                known.join(", ")
            ));
        }
        if own.command.first().is_none_or(|c| c.is_empty()) {
            return Err(format!("console.{name}: command is empty"));
        }
    }
    let consoles = file.console.into_iter().map(|(n, own)| (n, own.command));
    Ok(Config {
        agents: file.agent,
        consoles: consoles.collect(),
    })
}

/// Whether a command can be started, looked up as a shell would.
pub fn installed(command: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        return runs(Path::new(command));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| runs(&dir.join(command)))
}

fn base(variable: &str, below_home: &str) -> PathBuf {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(below_home)
        });
    base.join("openseat-ade")
}

fn folders_file() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("folders.toml")
}

pub fn history_dir() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("history")
}

fn folders(file: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

/// The agent chosen for this folder the last time.
pub fn remembered(folder: &Path) -> Option<String> {
    folders(&folders_file()).remove(folder.to_str()?)
}

pub fn remember(folder: &Path, agent: &str) -> io::Result<()> {
    remember_in(&folders_file(), folder, agent)
}

fn remember_in(file: &Path, folder: &Path, agent: &str) -> io::Result<()> {
    let Some(folder) = folder.to_str() else {
        return Ok(());
    };
    let mut all = folders(file);
    all.insert(folder.into(), agent.into());
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let next = dir.join(format!("folders.{}.tmp", std::process::id()));
    std::fs::write(&next, toml::to_string(&all).map_err(io::Error::other)?)?;
    std::fs::rename(next, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_enough() {
        let own = parse("[agent.mine]\ncommand = [\"mine\", \"-x\"]")
            .unwrap()
            .agents;
        assert_eq!(own["mine"].command, ["mine", "-x"]);
        assert!(own["mine"].intro.is_empty());
    }

    #[test]
    fn mistakes_name_their_place() {
        let unknown = parse("[agent.mine]\ncommand = [\"mine\"]\nintro_text = \"x\"").unwrap_err();
        assert!(unknown.contains("intro_text"), "{unknown}");
        let empty = parse("[agent.mine]\ncommand = []").unwrap_err();
        assert!(empty.contains("agent.mine"), "{empty}");
        let none = parse("[console.cobol]\ncommand = [\"x\"]").unwrap_err();
        assert!(none.contains("cobol"), "{none}");
    }

    #[test]
    fn folders_are_remembered() {
        let dir = std::env::temp_dir().join(format!("ade-test-{}", crate::random_hex(8)));
        let file = dir.join("state/folders.toml");
        remember_in(&file, Path::new("/a \"b\""), "one").unwrap();
        remember_in(&file, Path::new("/c"), "two").unwrap();
        remember_in(&file, Path::new("/c"), "three").unwrap();
        let all = folders(&file);
        assert_eq!(all["/a \"b\""], "one");
        assert_eq!(all["/c"], "three");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
