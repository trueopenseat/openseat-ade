//! `ade give`: a file for the person to download.

use crate::client::{file_name, read, wrong};
use crate::core::Core;
use crate::module::{Asked, Later, Module, Running};
use crate::text::one_line;
use crate::wire::{Answer, Kind, Part};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::Instant;

pub static MODULE: Module = Module {
    name: "give",
    commands: &["give"],
    help: "  ade give FILE          give the user a file to download\n",
    ask,
    script: include_str!("../../web/give.js"),
    style: include_str!("../../web/give.css"),
    start: |core| Arc::new(Give(core)),
    ..Module::NONE
};

fn ask(args: &[&str]) -> Asked {
    let ["give", file] = args else {
        return Err(wrong("use \"ade give FILE\", with one file."));
    };
    Ok((json!({"cmd": "give", "name": file_name(file)}), read(file)?))
}

struct Give(Arc<Core>);

impl Running for Give {
    fn answer(self: Arc<Self>, request: Value, body: Vec<u8>, _until: Instant) -> Later<Answer> {
        Box::pin(async move {
            let name = one_line(request["name"].as_str().unwrap_or("file"));
            let part = Part {
                name: name.clone(),
                kind: Kind::Text,
                mime: String::new(),
                len: body.len(),
            };
            self.0.state().items.add(&name, true, vec![part], body);
            Answer::new(0, format!("The user can download {name}."))
        })
    }
}
