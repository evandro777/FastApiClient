//! The request body's Format button, over the formatter shared with FastEdit.
use code_edit_slint::code_edit::format::{self, Lang};
use fastapiclient_core::http::{AUTO_TEXT_LIMIT, small_text};

/// The text re-indented, or as it was when it cannot be (invalid, unsafe, too big, or with `{{…}}`).
pub fn format(text: &str, kind: i32, spaces: usize) -> String {
    let lang = match kind {
        3 => Some(Lang::Json),
        4 => Some(Lang::Xml),
        _ => None,
    };
    lang.filter(|_| small_text(text) && !text.contains("{{"))
        .and_then(|lang| format::format(text, lang, &" ".repeat(spaces), AUTO_TEXT_LIMIT).ok())
        .unwrap_or_else(|| text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_formatting_uses_the_shared_byte_limit_and_bounds_expansion() {
        for size in [AUTO_TEXT_LIMIT - 1, AUTO_TEXT_LIMIT, AUTO_TEXT_LIMIT + 1] {
            for (kind, body) in [(3, "[0]"), (4, "<r><a/></r>")] {
                let text = format!("{body}{}", " ".repeat(size - body.len()));
                assert_eq!(format(&text, kind, 4) != text, size <= AUTO_TEXT_LIMIT);
            }
        }
        for (kind, text) in [
            (3, format!("[{}0]", "0,".repeat(12_000))),
            (4, format!("{}{}", "<r>".repeat(300), "</r>".repeat(300))),
        ] {
            assert!(small_text(&text));
            assert_eq!(format(&text, kind, 4), text);
        }
    }

    #[test]
    fn templates_and_refused_documents_stay_verbatim() {
        assert_eq!(format("[1]", 3, 2), "[\n  1\n]");
        for source in ["{\"x\":}", "{/* unfinished", "{\"x\":\"{{v}}\"}"] {
            assert_eq!(format(source, 3, 4), source);
        }
        for source in ["<a>", "<!DOCTYPE a><a/>", "<a><b>{{v}}</b></a>"] {
            assert_eq!(format(source, 4, 4), source);
        }
    }
}
