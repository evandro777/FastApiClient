use std::ops::Range;

use fastapiclient_core::contract;
use serde_json::Value;

pub struct PathSource {
    pointer: String,
    before: String,
    after: String,
    indent: usize,
    json: bool,
    outside: Value,
}

impl PathSource {
    pub fn new(text: &str, pointer: &str, keys: &[String], yaml_key: Option<usize>) -> Option<(Self, String)> {
        let (mut document, format) = contract::parse(text).ok()?;
        let value = document.pointer_mut(pointer)?;
        let json = format == "json";
        let (range, indent) = if json {
            let (key, range) = json_member(text, keys)?;
            let line_prefix = text[..key].rsplit('\n').next()?;
            let indent = if line_prefix.bytes().all(|byte| byte == b' ') {
                line_prefix.len()
            } else {
                0
            };
            (range, indent)
        } else {
            yaml_block(text, yaml_key?)?
        };
        let original = (!json).then(|| value.clone());
        // Confirm the span by replacing it with a different value and checking the whole document.
        let mut probe = serde_json::json!({"x-fastapiclient-path": true});
        if *value == probe {
            probe = Value::Null;
        }
        *value = probe.clone();
        let mut source = Self {
            pointer: pointer.into(),
            before: text[..range.start].into(),
            after: text[range.end..].into(),
            indent,
            json,
            outside: Value::Null,
        };
        let probe_text = source.assemble(&probe.to_string());
        if contract::parse(&probe_text).ok()?.0 != document {
            return None;
        }
        *document.pointer_mut(pointer)? = Value::Null;
        source.outside = document;
        let fragment = source.decode(&text[range]);
        if let Some(original) = original
            && contract::parse(&format!("{fragment}\n")).ok()?.0 != original
        {
            return None;
        }
        Some((source, fragment))
    }

    fn decode(&self, fragment: &str) -> String {
        let indent = " ".repeat(self.indent);
        fragment
            .split('\n')
            .enumerate()
            .map(|(index, line)| {
                if self.json && index == 0 {
                    line
                } else {
                    line.strip_prefix(&indent).unwrap_or(line)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn assemble(&self, fragment: &str) -> String {
        let mut text = self.before.clone();
        let indent = " ".repeat(self.indent);
        for (index, line) in fragment.split('\n').enumerate() {
            if index > 0 {
                text.push('\n');
            }
            if (!self.json || index > 0) && !line.is_empty() && line != "\r" {
                text.push_str(&indent);
            }
            text.push_str(line);
        }
        text.push_str(&self.after);
        text
    }

    pub fn edit(&self, fragment: &str) -> Option<String> {
        let text = self.assemble(fragment);
        if self.json && serde_json::from_str::<Value>(fragment).is_ok() {
            return Some(text);
        }
        // Malformed text stays in the draft for repair. A valid merge may only change this path.
        if let Ok((mut document, _)) = contract::parse(&text) {
            if self.json {
                return None;
            }
            *document.pointer_mut(&self.pointer)? = Value::Null;
            if document != self.outside {
                return None;
            }
        }
        Some(text)
    }

    pub fn offset(&self, text: &str, offset: usize) -> Option<usize> {
        if offset > text.len().checked_sub(self.after.len())? {
            return None;
        }
        Some(self.decode(text.get(self.before.len()..offset)?).len())
    }
}

pub fn json_member(text: &str, keys: &[String]) -> Option<(usize, Range<usize>)> {
    let mut offset = 0;
    let mut member = 0;
    for key in keys {
        let object = text.get(offset..)?.trim_start();
        let mut rest = object.strip_prefix('{')?.trim_start();
        loop {
            let mut name = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            let found = name.next()?.ok()?;
            let value = rest.get(name.byte_offset()..)?.trim_start().strip_prefix(':')?;
            if found == *key {
                member = text.len() - rest.len();
                offset = text.len() - value.trim_start().len();
                break;
            }
            let mut skip = serde_json::Deserializer::from_str(value).into_iter::<Value>();
            skip.next()?.ok()?;
            rest = value
                .get(skip.byte_offset()..)?
                .trim_start()
                .strip_prefix(',')?
                .trim_start();
        }
    }
    let mut value = serde_json::Deserializer::from_str(text.get(offset..)?).into_iter::<Value>();
    value.next()?.ok()?;
    Some((member, offset..offset + value.byte_offset()))
}

fn yaml_block(text: &str, key: usize) -> Option<(Range<usize>, usize)> {
    let line_start = text[..key].rfind('\n').map_or(0, |at| at + 1);
    let key_indent = key - line_start;
    let start = key + text[key..].find('\n')? + 1;
    let mut indent = usize::MAX;
    let mut end = start;
    let mut line_start = start;
    for line in text[start..].split_inclusive('\n') {
        let content = line.trim_start();
        if !content.is_empty() && !content.starts_with('#') {
            let spaces = line.len() - content.len();
            if spaces <= key_indent {
                break;
            }
            indent = indent.min(spaces);
            end = line_start + line.trim_end_matches(['\r', '\n']).len();
        }
        line_start += line.len();
    }
    (end > start).then_some((start..end, indent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_one_json_path_and_preserves_surrounding_source() {
        let text = r#"{ "info": {"title":"Café"}, "paths": {"/a~b": { "get": {}, "post": {} }, "/other": {} }}"#;
        let keys = ["paths".into(), "/a~b".into()];
        let (scope, fragment) = PathSource::new(text, "/paths/~1a~0b", &keys, None).unwrap();
        assert_eq!(fragment, r#"{ "get": {}, "post": {} }"#);
        let at = text.find("\"post\"").unwrap();
        assert_eq!(scope.offset(text, at), fragment.find("\"post\""));
        assert_eq!(scope.offset(text, text.find("\"/other\"").unwrap()), None);
        assert_eq!(
            scope.edit(&fragment.replace("post", "put")).unwrap(),
            text.replace("post", "put")
        );
        assert!(contract::parse(&scope.edit("{").unwrap()).is_err());
        assert!(scope.edit(r#"{},"/injected":{}"#).is_none());
    }

    #[test]
    fn presents_pretty_json_without_the_full_documents_indent() {
        let text = "{\n  \"paths\": {\n    \"/a\": {\n      \"get\": {}\n    }\n  }\n}";
        let keys = ["paths".into(), "/a".into()];
        let (scope, fragment) = PathSource::new(text, "/paths/~1a", &keys, None).unwrap();
        assert_eq!(fragment, "{\n  \"get\": {}\n}");
        assert_eq!(scope.edit(&fragment).as_deref(), Some(text));
    }

    #[test]
    fn keeps_yaml_comments_and_block_scalars_around_a_path() {
        let text = "info: # preserve\n  title: Pet store\npaths:\n  '/a':\n    # within the path\n    get:\n      description: |\n        first line\n        second line\n  # for the other path\n  /b: {} # preserve\n";
        let keys = ["paths".into(), "/a".into()];
        let key = text.find("'/a'").unwrap();
        let (scope, fragment) = PathSource::new(text, "/paths/~1a", &keys, Some(key)).unwrap();
        assert!(fragment.starts_with("# within the path\nget:"));
        assert!(!fragment.contains("for the other path"));
        assert_eq!(
            scope.offset(text, text.find("description:").unwrap()),
            fragment.find("description:")
        );
        let edited = scope.edit(&fragment.replace("second line", "changed line")).unwrap();
        assert_eq!(edited, text.replace("second line", "changed line"));
    }

    #[test]
    fn refuses_to_edit_yaml_that_cannot_be_addressed_independently() {
        let text = "paths:\n  /a: &shared\n    get: {}\n  /b: *shared\n";
        let keys = ["paths".into(), "/a".into()];
        assert!(PathSource::new(text, "/paths/~1a", &keys, text.find("/a")).is_none());
    }
}
