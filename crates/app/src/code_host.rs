//! The shared code editors (FastEdit's `code-edit`), one per slot. Each screen owns its text: `load` brings it into
//! the slot, and what the person does goes back through `edits` and `edited-texts` (see ui/code-edit.slint).
use std::{cell::RefCell, rc::Rc};

use code_edit_slint::{
    code_edit::buffer::normalize,
    host::{Event, Host},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{CodeEditing, EditorHost, EditorView, GutterRow, KeyReply, Main, SelRect, Span, editor, payload};

pub const REQUEST: usize = 0;
const SLOTS: usize = 5;
/// The two slots of the contract view, whose text may be JSON or YAML.
const CONTRACT: [usize; 2] = [3, 4];

fn spaces(ui: &Main) -> usize {
    if ui.get_indent_spaces() == 2 { 2 } else { 4 }
}

/// The file name that stands for a syntax kind; the editor takes its grammar from it.
fn language(slot: usize, kind: i32, text: &str) -> &'static str {
    match kind {
        _ if CONTRACT.contains(&slot) && text.trim_start().starts_with(['{', '[']) => "a.json",
        _ if CONTRACT.contains(&slot) => "a.yaml",
        3 => "a.json",
        4 => "a.xml",
        _ => "",
    }
}

/// Where byte `at` of `text` is once its line breaks are `\n`, as the editor keeps them.
fn without_cr(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    at - text.as_bytes()[..at].windows(2).filter(|w| w == b"\r\n").count()
}

/// The editor keeps `\n`: `new` gets the CRLF of the text it came from, which is what is sent and saved.
/// shortcut: a lone `\r`, or a text that mixes both, is not kept as it was.
fn with_breaks_of(old: &str, new: String) -> String {
    if old.contains("\r\n") {
        new.replace('\n', "\r\n")
    } else {
        new
    }
}

fn offer(host: &Host, ui: &Main, all: bool) {
    let names: Vec<String> = ui.get_var_names().iter().map(String::from).collect();
    let matches = editor::var_matches(&names, &host.text(REQUEST), host.cursor(REQUEST), all);
    host.set_completions(REQUEST, matches);
}

pub fn wire(ui: &Main) -> Rc<Host> {
    let host = code_edit_slint::host!(ui, SLOTS);
    let global = ui.global::<CodeEditing>();
    // The software renderer treats "monospace" as a literal name; resolve the system's generic family first.
    let mut fonts = slint::fontique_012::shared_collection();
    let mono = fonts
        .generic_families(slint::fontique_012::fontique::GenericFamily::Monospace)
        .next();
    if let Some(family) = mono {
        global.set_monospace_family(fonts.family_name(family).unwrap_or("DejaVu Sans Mono").into());
    }
    let edits = Rc::new(VecModel::from(vec![0; SLOTS]));
    let texts = Rc::new(VecModel::from(vec![SharedString::new(); SLOTS]));
    global.set_edits(ModelRc::from(edits.clone()));
    global.set_edited_texts(ModelRc::from(texts.clone()));
    // What each screen loaded, with its own line breaks: offsets and copies refer to it.
    let loaded: Rc<RefCell<[SharedString; SLOTS]>> = Rc::default();

    let weak = ui.as_weak();
    host.listen({
        let loaded = loaded.clone();
        move |host, slot, event| {
            let Some(ui) = weak.upgrade() else { return };
            match event {
                Event::Changed => {
                    let text = SharedString::from(with_breaks_of(&loaded.borrow()[slot], host.text(slot)));
                    loaded.borrow_mut()[slot] = text.clone();
                    texts.set_row_data(slot, text);
                    edits.set_row_data(slot, edits.row_data(slot).unwrap_or(0).wrapping_add(1));
                    if slot == REQUEST {
                        offer(host, &ui, false);
                    }
                }
                Event::Complete if slot == REQUEST => offer(host, &ui, true),
                Event::Pick(index) if slot == REQUEST => {
                    let names: Vec<String> = ui.get_var_names().iter().map(String::from).collect();
                    let (text, caret) = (host.text(slot), host.cursor(slot));
                    // With a `{{` open this filters as the list did, and with none it is every name, as it was.
                    if let Some(name) = editor::var_matches(&names, &text, caret, true).get(index) {
                        let (new, caret) = editor::var_insert(&text, caret, name);
                        host.replace(slot, &new, caret);
                        host.set_completions(slot, Vec::new());
                    }
                }
                _ => {}
            }
        }
    });

    let (h, l, weak) = (host.clone(), loaded.clone(), ui.as_weak());
    global.on_load(move |slot, text, kind, read_only| {
        let (Some(ui), Ok(slot)) = (weak.upgrade(), usize::try_from(slot)) else {
            return;
        };
        h.set_read_only(slot, read_only);
        h.set_indent(slot, spaces(&ui));
        h.set_language(slot, language(slot, kind, &text));
        // The same text keeps its caret and undo history.
        if h.text(slot) != normalize(&text) {
            h.set_text(slot, &text);
        }
        if let Some(kept) = l.borrow_mut().get_mut(slot) {
            *kept = text;
        }
    });
    let h = host.clone();
    global.on_reset(move |slot| {
        let slot = slot.max(0) as usize;
        h.set_text(slot, &h.text(slot));
    });
    let (h, weak) = (host.clone(), ui.as_weak());
    global.on_format(move |slot, kind| {
        let (Some(ui), Ok(slot)) = (weak.upgrade(), usize::try_from(slot)) else {
            return;
        };
        let text = h.text(slot);
        let formatted = payload::format(&text, kind, spaces(&ui));
        if formatted != text {
            h.replace(slot, &formatted, h.cursor(slot));
        }
    });
    let (h, l) = (host.clone(), loaded.clone());
    global.on_select(move |slot, anchor, caret| {
        let (h, l) = (h.clone(), l.clone());
        // After the screen's other handlers, so a text that changed with this selection is loaded first.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let slot = slot.max(0) as usize;
            let Some(text) = l.borrow().get(slot).cloned() else {
                return;
            };
            let at = |offset: i32| without_cr(&text, offset.max(0) as usize);
            h.select(slot, at(anchor)..at(caret));
        });
    });
    let h = host.clone();
    global.on_find(move |slot, needle, forward, stay| {
        let (index, total) = h.find(slot.max(0) as usize, &needle, forward, stay);
        if needle.is_empty() {
            SharedString::new()
        } else {
            format!("{index}/{total}").into()
        }
    });
    let h = host.clone();
    global.on_focus(move |slot| h.focus(slot.max(0) as usize));
    let (h, l) = (host.clone(), loaded);
    let selection_host = host.clone();
    global.on_selection(move |slot| {
        let range = selection_host.selection(slot.max(0) as usize);
        let text = range.map_or_else(String::new, |r| {
            selection_host.text(slot.max(0) as usize)[r].to_string()
        });
        // It pre-fills a one-line find box, so several lines are no needle.
        if text.contains('\n') {
            SharedString::new()
        } else {
            text.into()
        }
    });
    global.on_copy_all(move |slot| {
        let slot = slot.max(0) as usize;
        let Some(text) = l.borrow().get(slot).cloned() else {
            return;
        };
        h.copy(slot, &text);
    });
    host
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_skip_the_carriage_returns_before_them() {
        assert_eq!(without_cr("a\r\nb\r\nc", 6), 4);
        assert_eq!(without_cr("a\r\nb", 1), 1);
        assert_eq!(without_cr("abc", 99), 3);
    }

    #[test]
    fn an_edited_text_keeps_its_crlf() {
        assert_eq!(with_breaks_of("a\r\nb", "a\nb\nc".into()), "a\r\nb\r\nc");
        assert_eq!(with_breaks_of("a\nb", "a\nb".into()), "a\nb");
        assert_eq!(with_breaks_of("", "a\n".into()), "a\n");
    }

    #[test]
    fn the_language_comes_from_the_kind_and_for_contracts_from_the_text() {
        assert_eq!(language(0, 3, ""), "a.json");
        assert_eq!(language(1, 0, "{}"), "");
        assert_eq!(language(3, 0, " {\"openapi\": 1}"), "a.json");
        assert_eq!(language(4, 0, "type: object"), "a.yaml");
    }
}
