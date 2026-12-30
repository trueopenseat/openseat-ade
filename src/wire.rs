//! One form for everything that carries content: a line of JSON, then bytes.
//! Used in the files between `ade` and the program, and towards the page.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: u32 = 1;
/// The largest request file.
pub const MAX_REQUEST: u64 = 32 << 20;

pub fn pack(head: &Value, body: &[u8]) -> Vec<u8> {
    let mut out = head.to_string().into_bytes();
    out.push(b'\n');
    out.extend_from_slice(body);
    out
}

pub fn unpack(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = data.iter().position(|b| *b == b'\n')?;
    Some((&data[..end], &data[end + 1..]))
}

/// What the panel can draw.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Md,
    Html,
    Pdf,
    Image,
    Csv,
    Mermaid,
    Diff,
    Text,
}

/// One file inside a request. The contents follow each other in the body.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Part {
    pub name: String,
    pub kind: Kind,
    /// Only for pictures.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mime: String,
    pub len: usize,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Request {
    pub v: u32,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum What {
    Show {
        title: String,
        parts: Vec<Part>,
        /// Embedded files that could not be read, with the reason.
        #[serde(default)]
        problems: Vec<String>,
    },
    Look {
        #[serde(default)]
        all: bool,
    },
    Give {
        name: String,
    },
    /// The code stands in the body.
    Run {
        lang: String,
        /// `code`, `news`, `all` or `stop`.
        how: String,
    },
    /// These three see earlier sessions only with `all`, and only if the
    /// person allows it.
    List {
        words: String,
        #[serde(default)]
        all: bool,
    },
    Open {
        name: String,
        #[serde(default)]
        all: bool,
    },
    Read {
        name: String,
        #[serde(default)]
        all: bool,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Answer {
    pub v: u32,
    pub exit: u8,
    pub text: String,
}

impl Answer {
    pub fn new(exit: u8, text: impl Into<String>) -> Self {
        Answer {
            v: VERSION,
            exit,
            text: text.into(),
        }
    }
}
