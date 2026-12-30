//! The languages of the consoles. The rest of the program knows none of them.
//!
//! A language is an entry here and a start file, which does this:
//!
//! - It loads what the person's own start file would.
//! - It writes marks, `ESC ] 777 ; ade ; WORD ; NAME BEL` (or `ESC \` for BEL).
//!   WORD is the third line of the file `door`. A mark without it is only text,
//!   so that no file or log that is printed can speak for the person.
//!   `ready` stands before each main prompt, `rest` before the prompt for the
//!   rest of something if its line editor draws only letters, and `start` where
//!   the agent's code begins. If its line editor draws more than letters, also
//!   `code;HEX` with what was typed, before it runs, and `more` before the
//!   prompt for the rest of something. `SOFT` in `console.rs` is another way.
//! - It offers a short call that runs the file `N.EXT` in the folder of the
//!   console, as if typed, up to the first error.
//! - It connects to the port in the file `door`, sends the key below it, and
//!   then messages: a line of JSON, a line end, the content. The `kind` is
//!   `plot`, `table`, `html`, `text` or `done`.

use std::ffi::OsString;
use std::path::Path;

pub struct Lang {
    /// As in `ade run NAME`.
    pub name: &'static str,
    pub title: &'static str,
    pub command: &'static [&'static str],
    /// A command in the project folder that comes before.
    pub local: &'static str,
    pub extension: &'static str,
    pub start: (&'static str, &'static str),
    /// `{n}` stands for the number of the code.
    pub call: &'static str,
    /// Arguments; `{start}` stands for the path of the start file.
    pub args: &'static [&'static str],
    /// Variables with the same place.
    pub env: &'static [(&'static str, &'static str)],
    /// It writes marks in the other way, and says itself what was typed.
    pub soft: bool,
    /// The keys that interrupt it, with a pause between the parts.
    pub interrupt: &'static [&'static str],
    /// Whether its variables are gone then.
    pub forgets: bool,
    /// A variable that `env` replaces and that the start file needs to know.
    pub replaces: Option<&'static str>,
}

pub static LANGS: &[Lang] = &[
    Lang {
        name: "r",
        title: "R",
        command: &["R"],
        local: "",
        extension: "R",
        start: ("start.R", include_str!("../../../consoles/start.R")),
        call: ".ade({n})",
        args: &["--no-save", "--quiet"],
        env: &[("R_PROFILE_USER", "{start}")],
        soft: false,
        interrupt: &["\x03"],
        forgets: false,
        replaces: Some("R_PROFILE_USER"),
    },
    Lang {
        name: "py",
        title: "Python",
        command: &["python3", "python"],
        local: ".venv/bin/python",
        extension: "py",
        start: ("start.py", include_str!("../../../consoles/start.py")),
        call: "_ade({n})",
        args: &["-q"],
        // From 3.13 on, the newer line editor cannot carry the marks.
        env: &[("PYTHONSTARTUP", "{start}"), ("PYTHON_BASIC_REPL", "1")],
        soft: false,
        interrupt: &["\x03"],
        forgets: false,
        replaces: Some("PYTHONSTARTUP"),
    },
    Lang {
        name: "jl",
        title: "Julia",
        command: &["julia"],
        local: "",
        extension: "jl",
        start: ("start.jl", include_str!("../../../consoles/start.jl")),
        call: "_ade({n})",
        args: &["--banner=no", "-i", "-L", "{start}"],
        env: &[],
        soft: false,
        interrupt: &["\x03"],
        forgets: false,
        replaces: None,
    },
    Lang {
        name: "ex",
        title: "Elixir",
        command: &["iex"],
        local: "",
        extension: "exs",
        start: ("start.exs", include_str!("../../../consoles/start.exs")),
        call: "AdePanel.run({n})",
        args: &["--dot-iex", "{start}"],
        env: &[],
        soft: true,
        // Ctrl-C is a menu there. Ctrl-G, then interrupt and connect again.
        interrupt: &["\x07", "i\r", "c\r"],
        forgets: true,
        replaces: None,
    },
];

pub fn find(name: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.name == name)
}

impl Lang {
    pub fn arguments(&self, dir: &Path) -> Vec<String> {
        let start = dir.join(self.start.0).to_string_lossy().into_owned();
        let fill = |a: &&str| a.replace("{start}", &start);
        self.args.iter().map(fill).collect()
    }

    pub fn variables(&self, dir: &Path) -> Vec<(&'static str, OsString)> {
        let start = dir.join(self.start.0).to_string_lossy().into_owned();
        let mut all: Vec<(&str, OsString)> = vec![
            ("ADE_CONSOLE", dir.into()),
            ("TERM", "xterm-256color".into()),
        ];
        // Without it, some print no letters beyond ASCII.
        if ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .all(|v| std::env::var_os(v).is_none_or(|v| v.is_empty()))
        {
            all.push(("LANG", "C.UTF-8".into()));
        }
        let before = self.replaces.and_then(std::env::var_os);
        all.push(("ADE_PROFILE_BEFORE", before.unwrap_or_default()));
        for (name, value) in self.env {
            all.push((name, value.replace("{start}", &start).into()));
        }
        all
    }
}
