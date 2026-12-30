//! A browser that the person and the agent share. Not built yet.

use crate::module::Module;

pub static MODULE: Module = Module {
    name: "browse",
    script: include_str!("../../web/browse.js"),
    style: include_str!("../../web/browse.css"),
    ..Module::NONE
};
