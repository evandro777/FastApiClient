//! Moves the selected node between the model and the editor widgets: `load` on selection, `store` when the user
//! has edited something.
use fastapiclient_core::{
    model::{Auth, Basic, Body, KeyValue, OAuth2, Request},
    workspace::Node,
};
use slint::{Model, SharedString, VecModel};
use std::rc::Rc;

use crate::{KeyValueRow, Main, Tables};

pub const STANDARD_METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// The tables always end with one blank row, so there is somewhere to type the next entry.
pub fn ensure_blank(table: &VecModel<KeyValueRow>) {
    let blank = |r: &KeyValueRow| r.key.is_empty() && r.value.is_empty() && r.description.is_empty();
    if table.row_count() == 0 || !table.row_data(table.row_count() - 1).is_some_and(|r| blank(&r)) {
        table.push(KeyValueRow {
            enabled: true,
            ..Default::default()
        });
    }
}

fn set_rows(table: &VecModel<KeyValueRow>, list: &[KeyValue]) {
    table.set_vec(
        list.iter()
            .map(|kv| KeyValueRow {
                enabled: kv.enabled,
                key: kv.key.as_str().into(),
                value: kv.value.as_str().into(),
                description: kv.description.as_str().into(),
            })
            .collect::<Vec<_>>(),
    );
    ensure_blank(table);
}

/// Blank rows are the editing placeholder, never data.
fn rows(table: &VecModel<KeyValueRow>) -> Vec<KeyValue> {
    table
        .iter()
        .filter(|r| !(r.key.is_empty() && r.value.is_empty() && r.description.is_empty()))
        .map(|r| KeyValue {
            key: r.key.into(),
            value: r.value.into(),
            description: r.description.into(),
            enabled: r.enabled,
        })
        .collect()
}

fn load_auth(ui: &Main, auth: &Auth) {
    let (kind, user, pass, token) = match auth {
        Auth::Inherit => (0, "", "", ""),
        Auth::None => (1, "", "", ""),
        Auth::Basic(b) => (2, b.username.as_str(), b.password.as_str(), ""),
        Auth::Bearer(t) => (3, "", "", t.as_str()),
        Auth::OAuth2(_) => (4, "", "", ""),
    };
    ui.set_auth_type(kind);
    ui.set_auth_username(user.into());
    ui.set_auth_password(pass.into());
    ui.set_auth_token(token.into());
}

/// `current` is what is stored now: OAuth 2.0 has no editor yet, so it must survive a round trip untouched.
fn read_auth(ui: &Main, current: &Auth) -> Auth {
    match ui.get_auth_type() {
        1 => Auth::None,
        2 => Auth::Basic(Basic {
            username: ui.get_auth_username().into(),
            password: ui.get_auth_password().into(),
        }),
        3 => Auth::Bearer(ui.get_auth_token().into()),
        4 => match current {
            Auth::OAuth2(o) => Auth::OAuth2(o.clone()),
            _ => Auth::OAuth2(OAuth2::default()),
        },
        _ => Auth::Inherit,
    }
}

pub fn load_body(ui: &Main, t: &Tables, body: &Body) {
    let (kind, text, file, form): (i32, &str, &str, &[KeyValue]) = match body {
        Body::None => (0, "", "", &[]),
        Body::FormData(kv) => (1, "", "", kv),
        Body::FormUrl(kv) => (2, "", "", kv),
        Body::Json(s) => (3, s, "", &[]),
        Body::Xml(s) => (4, s, "", &[]),
        Body::File(p) => (5, "", p, &[]),
    };
    ui.set_body_type(kind);
    ui.set_body_text(text.into());
    ui.set_body_file(file.into());
    set_rows(&t[2], form);
}

fn read_body(ui: &Main, t: &Tables) -> Body {
    match ui.get_body_type() {
        1 => Body::FormData(rows(&t[2])),
        2 => Body::FormUrl(rows(&t[2])),
        3 => Body::Json(ui.get_body_text().into()),
        4 => Body::Xml(ui.get_body_text().into()),
        5 => Body::File(ui.get_body_file().trim().into()),
        _ => Body::None,
    }
}

/// `methods` is the ComboBox model: the standard verbs, plus the request's own when it is a custom one.
pub fn load(ui: &Main, t: &Tables, methods: &VecModel<SharedString>, node: Node<'_>) {
    match node {
        Node::Project(p) => {
            set_rows(&t[1], &p.headers);
            load_auth(ui, &p.auth);
        }
        Node::Folder(f) => {
            set_rows(&t[1], &f.headers);
            load_auth(ui, &f.auth);
        }
        Node::Request(r) => {
            let mut list: Vec<SharedString> = STANDARD_METHODS.iter().map(|m| (*m).into()).collect();
            let index = STANDARD_METHODS.iter().position(|m| *m == r.method).unwrap_or_else(|| {
                list.push(r.method.as_str().into());
                list.len() - 1
            });
            methods.set_vec(list);
            ui.set_method_index(index as i32);
            ui.set_url(r.url.as_str().into());
            set_rows(&t[0], &r.query);
            set_rows(&t[1], &r.headers);
            load_auth(ui, &r.auth);
            load_body(ui, t, &r.body);
            let value = |name: &String| r.openapi_path_values.iter().find(|p| &p.key == name);
            t[3].set_vec(
                (r.openapi_path_parameters.iter())
                    .map(|name| KeyValueRow {
                        enabled: true,
                        key: name.into(),
                        value: value(name).map_or("", |p| &p.value).into(),
                        description: value(name).map_or("", |p| &p.description).into(),
                    })
                    .collect::<Vec<_>>(),
            );
        }
    }
}

/// Copies the widgets into the node; true when that changed it, so the caller knows to save.
pub fn store(ui: &Main, t: &Tables, methods: &VecModel<SharedString>, node: Node<'_>) -> bool {
    match node {
        Node::Project(p) => {
            let (headers, auth) = (rows(&t[1]), read_auth(ui, &p.auth));
            let changed = p.headers != headers || p.auth != auth;
            (p.headers, p.auth) = (headers, auth);
            changed
        }
        Node::Folder(f) => {
            let (headers, auth) = (rows(&t[1]), read_auth(ui, &f.auth));
            let changed = f.headers != headers || f.auth != auth;
            (f.headers, f.auth) = (headers, auth);
            changed
        }
        Node::Request(r) => {
            let method = methods
                .row_data(ui.get_method_index().max(0) as usize)
                .map_or_else(|| r.method.clone(), |m| m.to_string());
            let new = Request {
                name: r.name.clone(),
                method,
                url: ui.get_url().trim().into(),
                query: rows(&t[0]),
                headers: rows(&t[1]),
                auth: read_auth(ui, &r.auth),
                body: read_body(ui, t),
                openapi_operation: r.openapi_operation.clone(),
                openapi_path_parameters: r.openapi_path_parameters.clone(),
                // An empty field is "from the environment", not a stored value.
                openapi_path_values: rows(&t[3]).into_iter().filter(|p| !p.value.is_empty()).collect(),
                openapi_server_required: r.openapi_server_required,
            };
            let changed = *r != new;
            *r = new;
            changed
        }
    }
}

pub type Methods = Rc<VecModel<SharedString>>;

fn snap(text: &str, i: usize) -> usize {
    (0..=i.min(text.len()))
        .rev()
        .find(|&j| text.is_char_boundary(j))
        .unwrap_or(0)
}

/// Where an unfinished `{{partial` ends at `caret`: its start byte and the partial name typed so far.
fn open_var(text: &str, caret: usize) -> Option<(usize, &str)> {
    let caret = snap(text, caret);
    let start = text[..caret].rfind("{{")?;
    let partial = &text[start + 2..caret];
    (!partial.contains('}')).then_some((start, partial.trim_start()))
}

/// Names to offer at `caret`: those containing what follows an open `{{`; with none open, every name when `all`
/// (Ctrl+Space) and nothing otherwise.
pub fn var_matches(names: &[String], text: &str, caret: usize, all: bool) -> Vec<String> {
    match open_var(text, caret) {
        Some((_, p)) => {
            let p = p.to_lowercase();
            names
                .iter()
                .filter(|n| n.to_lowercase().contains(&p))
                .cloned()
                .collect()
        }
        None if all => names.to_vec(),
        None => vec![],
    }
}

/// `text` with `{{name}}` replacing the open `{{partial` before `caret`, or inserted at `caret` when none is open;
/// also the byte offset right after it.
pub fn var_insert(text: &str, caret: usize, name: &str) -> (String, usize) {
    let caret = snap(text, caret);
    let open = open_var(text, caret).map(|(s, _)| s);
    let start = open.unwrap_or(caret);
    let ins = format!("{{{{{name}}}}}");
    // The editor closes brackets as they are typed: the `}}` already there is the one of `ins`.
    let rest = &text[caret..];
    let rest = open.and_then(|_| rest.strip_prefix("}}")).unwrap_or(rest);
    (format!("{}{ins}{rest}", &text[..start]), start + ins.len())
}

/// Where the last edit ended, for fields that do not expose their cursor: `new` differs from `old` by one typed,
/// pasted or deleted run, so the caret sits at the end of what is not common suffix.
pub fn caret_after_edit(old: &str, new: &str) -> usize {
    let prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix.min(old.len().min(new.len()));
    let suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    snap(new, new.len() - suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        ["host", "db.port", "token"].map(String::from).to_vec()
    }

    #[test]
    fn braces_open_the_list_and_filter_it() {
        assert_eq!(var_matches(&names(), "{{", 2, false), names());
        assert_eq!(var_matches(&names(), "http://{{ho", 11, false), ["host"]);
        assert_eq!(var_matches(&names(), "{{port", 6, false), ["db.port"]);
        assert!(
            var_matches(&names(), "{{host}}", 8, false).is_empty(),
            "a closed one is done"
        );
        assert!(var_matches(&names(), "abc", 3, false).is_empty());
        assert_eq!(var_matches(&names(), "abc", 3, true), names(), "Ctrl+Space lists all");
    }

    #[test]
    fn insert_completes_or_adds_at_the_caret() {
        assert_eq!(var_insert("http://{{ho", 11, "host"), ("http://{{host}}".into(), 15));
        assert_eq!(var_insert("a/b", 2, "x"), ("a/{{x}}b".into(), 7));
        assert_eq!(
            var_insert("{{ho}}/a", 4, "host"),
            ("{{host}}/a".into(), 8),
            "auto-closed braces"
        );
        assert_eq!(var_insert("}}", 0, "x").0, "{{x}}}}", "nothing was open");
        assert_eq!(
            var_insert("é", 99, "x"),
            ("é{{x}}".into(), 7),
            "an out-of-range caret is clamped"
        );
    }

    #[test]
    fn caret_follows_the_last_edit() {
        assert_eq!(caret_after_edit("ab", "a{{b"), 3);
        assert_eq!(caret_after_edit("", "{{"), 2);
        assert_eq!(caret_after_edit("abcd", "ad"), 1);
        assert_eq!(caret_after_edit("aa", "aaa"), 3);
        assert_eq!(caret_after_edit("same", "same"), 4);
        // Never inside a character: "é" and "è" share their first byte.
        assert!(
            ["éx", "èx"]
                .iter()
                .all(|n| n.is_char_boundary(caret_after_edit("éx", n)))
        );
    }
}
