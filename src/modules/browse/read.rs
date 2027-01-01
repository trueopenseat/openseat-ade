//! A page as text for the agent: what stands there, and its controls.
//!
//! It comes from the tree that the browser makes for screen readers.

use crate::text::{one_line, short};
use serde_json::Value;
use std::collections::HashMap;

/// So much of a page goes into one answer.
const LETTERS: usize = 4000;
const CONTROLS: usize = 200;
/// So many parts of a page are asked for at once.
const PARTS: usize = 100;
/// The same if the agent wants all of it.
const ALL_LETTERS: usize = 100_000;
const ALL_PARTS: usize = 500;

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
    /// The nodes whose children are needed to go on.
    pub missing: Vec<String>,
}

/// What is known of a page. A long one is fetched only as far as it is read.
pub struct Tree {
    root: String,
    nodes: HashMap<String, Value>,
}

impl Tree {
    /// The first node is the page itself.
    pub fn new(nodes: Vec<Value>) -> Tree {
        let mut tree = Tree {
            root: String::new(),
            nodes: HashMap::new(),
        };
        tree.root = nodes.first().map(id).unwrap_or_default();
        tree.add(nodes);
        tree
    }

    fn add(&mut self, nodes: Vec<Value>) {
        self.nodes.extend(nodes.into_iter().map(|n| (id(&n), n)));
    }

    /// Adds what stands below a node. The page may have changed since the
    /// node came, so what it said about its children no longer counts.
    pub fn fill(&mut self, parent: &str, nodes: Vec<Value>) {
        let children = nodes.iter().filter(|n| n["parentId"] == parent);
        let children: Vec<_> = children.map(|n| n["nodeId"].clone()).collect();
        self.add(nodes);
        if let Some(parent) = self.nodes.get_mut(parent) {
            parent["childIds"] = children.into();
        }
    }

    pub fn title(&self) -> String {
        let root = self.nodes.get(&self.root);
        one_line(root.map_or("", |root| text(root, "name")))
    }
}

fn id(node: &Value) -> String {
    node["nodeId"].as_str().unwrap_or_default().into()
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

/// Whether a control is one of those that the agent reads. What another one
/// holds is not. The nodes go from the control up to the page.
pub fn is_read(nodes: &[Value]) -> bool {
    nodes
        .windows(2)
        .all(|pair| control(&pair[1]).is_none() || text(&pair[0], "role") == "group")
}

struct Reader<'a> {
    nodes: &'a HashMap<String, Value>,
    missing: Vec<String>,
    /// The most that may be missing.
    parts: usize,
    /// So many lines stand before the first gap.
    whole: usize,
    lines: Vec<(String, bool)>,
    line: String,
    /// The line may end here. Around a word in a line the text has spaces,
    /// and at the edge of a block it has none.
    edge: bool,
    controls: Vec<Control>,
}

/// The page, or its beginning. With `all`, much more of it.
pub fn read(tree: &Tree, all: bool) -> Text {
    let mut reader = Reader {
        nodes: &tree.nodes,
        missing: vec![],
        parts: if all { ALL_PARTS } else { PARTS },
        whole: usize::MAX,
        lines: vec![],
        line: String::new(),
        edge: false,
        controls: vec![],
    };
    if let Some(root) = tree.nodes.get(&tree.root) {
        reader.walk(root, 0);
        reader.end_line();
    }
    let Reader {
        mut lines,
        mut controls,
        missing,
        whole,
        ..
    } = reader;
    lines.truncate(whole);

    let (mut left, most) = match all {
        true => (ALL_LETTERS, usize::MAX),
        false => (LETTERS, CONTROLS),
    };
    let (mut out, mut known) = (vec![], 0);
    for (line, is_control) in lines {
        let long = line.chars().count() + 1;
        if long > left || is_control && known == most {
            if !is_control && left > 1 {
                out.push(short(&line, left - 2));
            }
            controls.truncate(known);
            return Text {
                text: out.join("\n"),
                controls,
                cut: true,
                missing: vec![],
            };
        }
        left -= long;
        known += usize::from(is_control);
        out.push(line);
    }
    controls.truncate(known);
    Text {
        text: out.join("\n"),
        controls,
        cut: !missing.is_empty(),
        missing,
    }
}

impl<'a> Reader<'a> {
    fn children(&mut self, node: &'a Value) -> Vec<&'a Value> {
        let ids = node["childIds"].as_array().map_or(&[][..], Vec::as_slice);
        let nodes = ids.iter().filter_map(|id| self.nodes.get(id.as_str()?));
        let nodes: Vec<_> = nodes.collect();
        if nodes.len() < ids.len() && !self.missing.contains(&id(node)) {
            self.whole = self.whole.min(self.lines.len());
            self.missing.push(id(node));
        }
        nodes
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
        if depth > DEEP || self.missing.len() >= self.parts {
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

    fn describe(&mut self, node: &'a Value, control: &Control) -> String {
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
    fn choices(&mut self, node: &'a Value) -> Vec<String> {
        let mut popup = self.children(node);
        popup.retain(|n| text(n, "role") == "MenuListPopup");
        let options = popup.into_iter().flat_map(|n| self.options(n, 0));
        options.collect()
    }

    fn options(&mut self, node: &'a Value, depth: usize) -> Vec<String> {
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

    fn page(nodes: &[Value]) -> Tree {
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
        Tree::new([&[root], nodes].concat())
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

        let name = "x".repeat(200);
        let lines: Vec<_> = (1..=900).map(|i| node(i, "button", &name, &[])).collect();
        let most = read(&page(&lines), true);
        assert!(most.cut);
        assert!(most.text.len() <= ALL_LETTERS && most.text.len() > ALL_LETTERS - 300);
        assert_eq!(most.text.lines().count(), most.controls.len());
    }

    #[test]
    fn a_tree_with_a_circle_has_an_end() {
        let tree = Tree::new(vec![
            node(1, "generic", "", &[2]),
            node(2, "generic", "", &[1]),
        ]);
        assert_eq!(read(&tree, false).text, "");
    }

    #[test]
    fn a_page_is_fetched_only_as_far_as_it_is_read() {
        let below = |parent: &str, mut child: Value| {
            child["parentId"] = parent.into();
            child
        };
        let rows: Vec<_> = (1..=5000).collect();
        let mut tree = Tree::new(vec![node(0, "RootWebArea", "Long", &rows)]);
        assert_eq!(read(&tree, false).missing, ["0"]);
        let children = rows.iter().map(|i| {
            let row = node(*i, "paragraph", "", &[i + 10000]);
            below("0", row)
        });
        tree.fill("0", children.collect());
        let mut asked = 0;
        let read = loop {
            let read = read(&tree, false);
            if read.missing.is_empty() {
                break read;
            }
            // What is there already is a true beginning.
            assert!(read.cut);
            for id in read.missing {
                asked += 1;
                // This one has gone in the meantime.
                let text = node(0, "StaticText", "x".repeat(99).as_str(), &[]);
                let mut text = below(&id, text);
                text["nodeId"] = format!("text {id}").into();
                tree.fill(&id, if id == "2" { vec![] } else { vec![text] });
            }
        };
        assert!(read.cut && asked <= PARTS, "{asked}");
        assert_eq!(read.text.lines().count(), 40);
    }

    #[test]
    fn what_a_control_holds_is_not_read() {
        let (page, list) = (
            node(1, "RootWebArea", "", &[]),
            node(2, "combobox", "", &[]),
        );
        let (option, group) = (node(3, "option", "M", &[]), node(4, "group", "", &[]));
        assert!(is_read(&[option.clone(), page.clone()]));
        assert!(!is_read(&[option.clone(), list.clone(), page.clone()]));
        assert!(is_read(&[option, group, list, page]));
    }
}
