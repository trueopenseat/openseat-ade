//! Large data for pages that the agent shows. Not built yet.

use crate::module::Module;

pub static MODULE: Module = Module {
    name: "data",
    frame: include_str!("../../web/data.frame.js"),
    ..Module::NONE
};
