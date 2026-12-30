//! A page as text for the agent: what stands there, and its controls.
//!
//! It comes from the tree that the browser makes for screen readers.

use crate::text::{one_line, short};
use serde_json::Value;
use std::collections::HashMap;

/// So much of a page goes into one answer, unless the agent wants all of it.
const LETTERS: usize = 4000;
const CONTROLS: usize = 200;

/// Something that can be clicked or filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    /// The number of the browser for it.
    pub node: i64,
    pub role: String,
    pub name: String,
}

pub struct Text {
    pub text: String,
    /// The first one has the number 1.
    pub controls: Vec<Control>,
    /// Whether something is missing.
    pub cut: bool,
}

/// The tree is not deeper than this for us.
const DEEP: usize = 500;

/// Roles that can be clicked or filled in, and how the agent reads them.
fn called(role: &str) -> Option<&str> {
    Some(match role {
        "button" | "link" | "textbox" | "searchbox" | "checkbox" | "radio" | "switch"
        | "slider" | "spinbutton" | "tab" | "option" | "menuitem" | "menuitemcheckbox"
        | "menuitemradio" | "treeitem" => role,
        "combobox" => "list",
        "Date" | "DateTime" | "InputTime" => "date",
        "ColorWell" => "color",
        "DisclosureTriangle" => "button",
        _ => return None,
    })
}

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node[key]["value"].as_str().unwrap_or_default()
}

fn property<'a>(node: &'a Value, name: &str) -> &'a Value {
    let all = node["properties"].as_array();
    let found = all.and_then(|all| all.iter().find(|p| p["name"] == name));
    found.map_or(&Value::Null, |p| &p["value"]["value"])
}

/// The control that a node is, if it is one.
pub fn control(node: &Value) -> Option<Control> {
    if node["ignored"] == true {
        return None;
    }
    // A part of the page in which one can write
    let written = property(node, "editable") == "richtext" && property(node, "focusable") == true;
    let role = called(text(node, "role")).or(written.then_some("textbox"))?;
    Some(Control {
        node: node["backendDOMNodeId"].as_i64()?,
        role: role.into(),
        name: one_line(text(node, "name").trim()),
    })
}

struct Reader<'a> {
    nodes: HashMap<&'a str, &'a Value>,
    lines: Vec<(String, bool)>,
    line: String,
    /// The line may end here. Around a word in a line the text has spaces,
    /// and at the edge of a block it has none.
    edge: bool,
    controls: Vec<Control>,
}

pub fn read(tree: &Value, all: bool) -> Text {
    let nodes = tree["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    let mut reader = Reader {
        nodes: nodes
            .iter()
            .filter_map(|n| Some((n["nodeId"].as_str()?, n)))
            .collect(),
        lines: vec![],
        line: String::new(),
        edge: false,
        controls: vec![],
    };
    if let Some(root) = nodes.first() {
        reader.walk(root, 0);
        reader.end_line();
    }
    let Reader {
        lines,
        mut controls,
        ..
    } = reader;

    let (mut out, mut left, mut known) = (vec![], LETTERS, 0);
    for (line, is_control) in lines {
        let long = line.chars().count() + 1;
        if !all && (long > left || is_control && known == CONTROLS) {
            if !is_control && left > 1 {
                out.push(short(&line, left - 2));
            }
            controls.truncate(known);
            return Text {
                text: out.join("\n"),
                controls,
                cut: true,
            };
        }
        left = left.saturating_sub(long);
        known += usize::from(is_control);
        out.push(line);
    }
    Text {
        text: out.join("\n"),
        controls,
        cut: false,
    }
}

impl<'a> Reader<'a> {
    fn children(&self, node: &'a Value) -> Vec<&'a Value> {
        let ids = node["childIds"].as_array().into_iter().flatten();
        ids.filter_map(|id| self.nodes.get(id.as_str()?).copied())
            .collect()
    }

    fn add(&mut self, text: &str) {
        let edge = std::mem::take(&mut self.edge);
        if edge && !self.line.ends_with(' ') && !text.starts_with(' ') {
            self.end_line();
        }
        self.line += text;
    }

    fn end_line(&mut self) {
        self.edge = false;
        let line = std::mem::take(&mut self.line);
        if !line.trim().is_empty() {
            self.lines.push((line.trim().into(), false));
        }
    }

    fn walk(&mut self, node: &'a Value, depth: usize) {
        if depth > DEEP {
            return;
        }
        if let Some(control) = control(node) {
            self.end_line();
            let line = self.describe(node, &control);
            self.lines.push((line, true));
            self.controls.push(control);
            // What it holds is in its name. Below an entry of a tree are others.
            for child in self.children(node) {
                if text(child, "role") == "group" {
                    self.walk(child, depth + 1);
                }
            }
            return;
        }
        let role = match node["ignored"] == true {
            true => "",
            false => text(node, "role"),
        };
        let inline = match role {
            "StaticText" => {
                for (i, piece) in text(node, "name").split('\n').enumerate() {
                    if i > 0 {
                        self.end_line();
                    }
                    self.add(&one_line(piece));
                }
                return;
            }
            "ListMarker" => {
                self.add(&one_line(text(node, "name")));
                return;
            }
            "image" | "img" => {
                let name = text(node, "name");
                if !name.is_empty() {
                    self.add(&format!("(picture: {})", short(&one_line(name), 200)));
                }
                true
            }
            "Iframe" => {
                self.end_line();
                self.line += "(a frame, which only the user can see)";
                false
            }
            "cell" | "gridcell" | "columnheader" | "rowheader" => {
                if !self.line.is_empty() {
                    self.line += " | ";
                }
                true
            }
            "" | "emphasis" | "strong" | "code" | "mark" | "time" | "deletion" | "insertion"
            | "subscript" | "superscript" | "LabelText" | "Abbr" => true,
            "generic" => {
                self.edge = true;
                for child in self.children(node) {
                    self.walk(child, depth + 1);
                }
                self.edge = true;
                return;
            }
            _ => false,
        };
        if !inline {
            self.end_line();
        }
        for child in self.children(node) {
            self.walk(child, depth + 1);
        }
        if !inline {
            self.end_line();
        }
    }

    fn describe(&self, node: &'a Value, control: &Control) -> String {
        let number = self.controls.len() + 1;
        let name = short(&control.name, 200);
        let mut line = format!("[{number}] {} \"{name}\"", control.role);
        let value = &node["value"]["value"];
        let value = value.as_str().map_or_else(
            || value.as_f64().map(|v| v.to_string()).unwrap_or_default(),
            |v| short(&one_line(v), 500),
        );
        if !value.is_empty() {
            line += &format!(" = \"{value}\"");
        }
        let choices = self.choices(node);
        if !choices.is_empty() {
            let list: Vec<_> = choices
                .iter()
                .take(30)
                .map(|c| format!("\"{c}\""))
                .collect();
            let more = if choices.len() > 30 { ", …" } else { "" };
            line += &format!(", choices: {}{more}", list.join(", "));
        }
        for (name, word) in [
            ("checked", "checked"),
            ("pressed", "pressed"),
            ("selected", "selected"),
            ("expanded", "open"),
            ("disabled", "disabled"),
        ] {
            let value = property(node, name);
            if value == true || value == "true" {
                line += &format!(" ({word})");
            }
        }
        line
    }

    /// What a closed list offers.
    fn choices(&self, node: &'a Value) -> Vec<String> {
        let popup = self.children(node).into_iter();
        let popup = popup.filter(|n| text(n, "role") == "MenuListPopup");
        let options = popup.flat_map(|n| self.options(n, 0));
        options.collect()
    }

    fn options(&self, node: &'a Value, depth: usize) -> Vec<String> {
        // A group of choices stands between.
        if depth > 3 {
            return vec![];
        }
        let inner = self.children(node).into_iter();
        inner
            .flat_map(|n| match text(n, "role") {
                "option" => vec![short(&one_line(text(n, "name")), 100)],
                _ => self.options(n, depth + 1),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: u32, role: &str, name: &str, children: &[u32]) -> Value {
        let children: Vec<_> = children.iter().map(u32::to_string).collect();
        json!({"nodeId": id.to_string(), "backendDOMNodeId": id, "ignored": role.is_empty(),
            "role": {"value": role}, "name": {"value": name}, "childIds": children})
    }

    fn with(mut node: Value, value: &str, properties: &[(&str, Value)]) -> Value {
        if !value.is_empty() {
            node["value"] = json!({"value": value});
        }
        let properties = properties.iter();
        node["properties"] = properties
            .map(|(name, value)| json!({"name": name, "value": {"value": value}}))
            .collect();
        node
    }

    fn page(nodes: &[Value]) -> Value {
        let ids = nodes
            .iter()
            .map(|n| n["backendDOMNodeId"].as_u64().unwrap() as u32);
        // Whoever is nobody's child stands directly in the page.
        let inner: Vec<_> = nodes
            .iter()
            .flat_map(|n| n["childIds"].as_array().unwrap())
            .collect();
        let top: Vec<u32> = ids
            .filter(|id| !inner.contains(&&json!(id.to_string())))
            .collect();
        let root = node(1000, "RootWebArea", "Shop", &top);
        let all = [&[root], nodes].concat();
        json!({"nodes": all})
    }

    #[test]
    fn blocks_are_lines_and_words_stay_together() {
        let tree = page(&[
            node(1, "heading", "Shop", &[2]),
            node(2, "StaticText", "Shop", &[]),
            node(3, "generic", "", &[4, 5, 7]),
            node(4, "StaticText", "Total ", &[]),
            // Such as a bold word
            node(5, "", "", &[6]),
            node(6, "StaticText", "40.00", &[]),
            node(7, "emphasis", "", &[8]),
            node(8, "StaticText", " EUR", &[]),
            node(9, "row", "", &[10, 12]),
            node(10, "cell", "a", &[11]),
            node(11, "StaticText", "a", &[]),
            node(12, "cell", "b", &[13]),
            node(13, "StaticText", "b", &[]),
            node(14, "image", "A dog", &[]),
            // A word with a name in the page looks like a block. Only the space tells.
            node(20, "paragraph", "", &[21, 22, 24]),
            node(21, "StaticText", "Sum ", &[]),
            node(22, "generic", "", &[23]),
            node(23, "StaticText", "7", &[]),
            node(24, "StaticText", " in all", &[]),
            node(25, "generic", "", &[26]),
            node(26, "StaticText", "one", &[]),
            node(27, "generic", "", &[28]),
            node(28, "StaticText", "two", &[]),
            node(15, "Iframe", "", &[]),
        ]);
        let read = read(&tree, false);
        assert_eq!(
            read.text,
            "Shop\nTotal 40.00 EUR\na | b\n(picture: A dog)\nSum 7 in all\none\ntwo\n(a frame, which only the user can see)"
        );
        assert!(!read.cut && read.controls.is_empty());
    }

    #[test]
    fn controls_have_numbers_and_say_their_state() {
        let tree = page(&[
            node(1, "button", "Apply", &[2]),
            node(2, "StaticText", "Apply", &[]),
            with(node(3, "textbox", "Code", &[]), "SAVE\n10", &[]),
            with(
                node(4, "checkbox", "Gift", &[]),
                "",
                &[("checked", json!("true"))],
            ),
            with(
                node(5, "button", "Buy", &[]),
                "",
                &[("disabled", json!(true))],
            ),
            with(node(6, "combobox", "Size", &[7]), "S", &[]),
            node(7, "MenuListPopup", "", &[8, 9]),
            node(8, "option", "S", &[]),
            node(9, "option", "M", &[]),
            with(
                node(10, "generic", "", &[]),
                "a note",
                &[("editable", json!("richtext")), ("focusable", json!(true))],
            ),
        ]);
        let read = read(&tree, false);
        assert_eq!(
            read.text,
            "[1] button \"Apply\"\n[2] textbox \"Code\" = \"SAVE 10\"\n[3] checkbox \"Gift\" (checked)\n\
             [4] button \"Buy\" (disabled)\n[5] list \"Size\" = \"S\", choices: \"S\", \"M\"\n\
             [6] textbox \"\" = \"a note\""
        );
        let nodes: Vec<_> = read.controls.iter().map(|c| c.node).collect();
        assert_eq!(nodes, [1, 3, 4, 5, 6, 10]);
        assert_eq!(read.controls[0].name, "Apply");
    }

    #[test]
    fn a_long_page_is_cut_and_only_what_is_told_has_a_number() {
        let lines: Vec<_> = (1..=300).map(|i| node(i, "button", "Press", &[])).collect();
        let short = read(&page(&lines), false);
        assert!(short.cut);
        assert!(short.text.len() <= LETTERS && short.controls.len() <= CONTROLS);
        assert_eq!(short.text.lines().count(), short.controls.len());
        let whole = read(&page(&lines), true);
        assert!(!whole.cut);
        assert_eq!(whole.controls.len(), 300);
    }

    #[test]
    fn a_tree_with_a_circle_has_an_end() {
        let tree = json!({"nodes": [node(1, "generic", "", &[2]), node(2, "generic", "", &[1])]});
        assert_eq!(read(&tree, false).text, "");
    }
}
