//! Advisory checks only: never rewrite the draft or change whether a request can be sent.
use crate::Validation;
use code_edit_slint::code_edit::format::{self, Lang, ProblemKind};
use fastapiclient_core::http::small_text;

// kind: 0 pending, 1 valid, 2 parser error, 3 template, 4 DTD, 5 comment, 6/7 newline, 8 tab, 9 control, 10 printable, 11 size.
pub fn check(text: &str, body_type: i32) -> Validation {
    let only = |kind| Validation {
        kind,
        ..Default::default()
    };
    let lang = match body_type {
        3 => Lang::Json,
        4 => Lang::Xml,
        _ => return Validation::default(),
    };
    if !small_text(text) {
        return only(11);
    }
    // Template contents need not follow JSON quoting or comment syntax, even while incomplete.
    if text.contains("{{") {
        return only(3);
    }
    let Err(problem) = format::check(text, lang) else {
        return only(1);
    };
    // A plain parser error names its place in the message.
    let located = problem.kind != ProblemKind::Parse;
    Validation {
        kind: problem.kind as i32,
        line: if located { problem.line as i32 } else { 0 },
        column: if located { problem.column as i32 } else { 0 },
        character: problem.character.into(),
        detail: problem.detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use code_edit_slint::code_edit::format::json_without_comments;

    #[test]
    fn large_payloads_skip_automatic_parsing() {
        use fastapiclient_core::http::AUTO_TEXT_LIMIT;
        for (kind, body) in [(3, "[0]"), (4, "<r/>")] {
            for size in [AUTO_TEXT_LIMIT - 1, AUTO_TEXT_LIMIT, AUTO_TEXT_LIMIT + 1] {
                let source = format!("{body}{}", " ".repeat(size - body.len()));
                assert_eq!(check(&source, kind).kind, if size <= AUTO_TEXT_LIMIT { 1 } else { 11 });
            }
        }
        assert_eq!(check(&"猫".repeat(AUTO_TEXT_LIMIT / 3 + 1), 3).kind, 11);
    }

    #[test]
    fn json_checks_syntax_and_accepts_comments_without_losing_locations() {
        for text in [
            r#"{"url":"https://example.com/*x*/","quote":"\""}"#,
            "[1, true, null]",
            "42",
        ] {
            assert_eq!(check(text, 3).kind, 1, "{text}");
        }
        assert_eq!(check("{/* 猫 */\n// note\n\"a\":1}", 3).kind, 1);
        let error = check("{/* 猫 */\n\"a\": }", 3);
        assert_eq!(error.kind, 10);
        assert!(error.detail.contains("line 2 column 6"));
        assert_eq!(json_without_comments("/*é*/\r\n{}").unwrap(), "      \r\n{}");
        let error = check("{\n  /* unfinished", 3);
        assert_eq!((error.kind, error.line, error.column), (5, 2, 3));
        for text in ["", "  \n", "{} {}", "{\"a\":1,}"] {
            assert!(matches!(check(text, 3).kind, 2 | 10), "{text}");
        }
    }

    #[test]
    fn json_diagnostics_name_actual_characters_and_use_source_columns() {
        let error = check("{\n    \"name\": \"Ana”\n}", 3);
        assert_eq!((error.kind, error.line, error.column), (7, 2, 18));
        assert_eq!(error.character, "↵, \\n, U+000A");
        for (ch, kind, code) in [
            ('\n', 6, "↵, \\n, U+000A"),
            ('\t', 8, "⇥, \\t, U+0009"),
            ('\u{1}', 9, "U+0001"),
            ('\r', 6, "↵, \\r, U+000D"),
        ] {
            let error = check(&format!("\"é猫{ch}x\""), 3);
            assert_eq!((error.kind, error.line, error.column), (kind, 1, 4));
            assert_eq!(error.character, code);
        }
        assert_eq!(check("\"Ana”\r\n", 3).kind, 7);
        let error = check("{\"é猫\": @}", 3);
        assert_eq!((error.kind, error.line, error.column), (10, 1, 8));
        assert_eq!(error.character, "@ (U+0040)");
        assert_eq!(check("{\"x\": ”}", 3).character, "” (U+201D)");
        assert_eq!(check("{/*é*/\"x\": @}", 3).column, 12);
        // Report the first parser failure, not an unrelated later control character.
        assert_eq!(check("{x: \"a\nb\"}", 3).character, "x (U+0078)");
        for source in ["", "{", "[1", "{\"a\":", "{\"a\": \"unfinished"] {
            let result = check(source, 3);
            assert_eq!(result.kind, 2);
            assert_eq!(
                result.detail,
                serde_json::from_str::<serde_json::Value>(source)
                    .unwrap_err()
                    .to_string()
            );
        }
    }

    #[test]
    fn templates_are_deferred_without_resolution() {
        for (text, kind) in [
            ("{\"a\": {{count}}}", 3),
            ("{{", 3),
            ("{{ $response('request', '$.a/*') }}", 3),
            ("<a>{{value}}</a>", 4),
        ] {
            assert_eq!(check(text, kind).kind, 3);
        }
    }

    #[test]
    fn xml_checks_well_formedness_without_loading_dtds() {
        for text in ["<a/>", "<?xml version=\"1.0\"?><a x=\"1\"><![CDATA[x]]>&amp;</a>"] {
            assert_eq!(check(text, 4).kind, 1);
        }
        for text in ["", " \n", "<a></b>", "<a/><b/>", "<a x=1/>", "<a>&unknown;</a>"] {
            assert_eq!(check(text, 4).kind, 2, "{text}");
        }
        let error = check("<a>\n</b>", 4);
        assert!(error.detail.contains("2:1"));
        assert_eq!(check("<!DOCTYPE a SYSTEM 'file:///tmp/unused'><a/>", 4).kind, 4);
        assert_eq!(check("", 0).kind, 0);
    }
}
