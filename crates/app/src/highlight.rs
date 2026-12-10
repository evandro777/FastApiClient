//! Formatting of the response (Beautified), off the window's thread. Colors are the editor's.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

use fastapiclient_core::http::{
    AUTO_TEXT_LIMIT, FormatError, MAX_BODY, pretty_json_limited, pretty_xml_limited, small_text,
};
use slint::ComponentHandle;

use crate::Main;

pub fn response_kind(text: &str, content_type: &str) -> i32 {
    let mime = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
        return 0;
    }
    let lower = text
        .trim_start()
        .chars()
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return 0;
    }
    if mime == "application/json" || mime.ends_with("+json") {
        return 3;
    }
    if matches!(mime.as_str(), "application/xml" | "text/xml") || mime.ends_with("+xml") {
        return 4;
    }
    let text = text.trim_start();
    if text.starts_with(['{', '[']) {
        return 3;
    }
    if text.starts_with('<') {
        return 4;
    }
    0
}

const MANUAL_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

// Notice: 0 success, 1 invalid document, 2 output limit. Automatic overflow stays silently raw.
fn response_display(text: &str, kind: i32, automatic: bool) -> (String, i32) {
    if automatic && !small_text(text) {
        return (String::new(), 2);
    }
    let limit = if automatic {
        AUTO_TEXT_LIMIT
    } else {
        MANUAL_OUTPUT_LIMIT
    };
    // Lossy UTF-8 decoding can expand each captured byte to a three-byte replacement character.
    let formatted = match kind {
        3 => pretty_json_limited(text, MAX_BODY * 3, limit),
        4 => match roxmltree::Document::parse(text) {
            Ok(doc) if code_edit_slint::code_edit::format::reindent_is_safe(&doc, text) => {
                pretty_xml_limited(text, MAX_BODY * 3, limit)
            }
            _ => Err(FormatError::Invalid),
        },
        _ => Err(FormatError::Invalid),
    };
    match formatted {
        Ok(text) => (text, 0),
        Err(FormatError::Invalid) => (text.into(), 1),
        Err(FormatError::Limit) => (String::new(), 2),
    }
}

#[cfg(test)]
#[path = "response_tests.rs"]
mod response_tests;

pub fn response(ui: &Main, text: &str, content_type: &str) {
    ui.set_response_ready(false);
    ui.set_response_pretty("".into());
    ui.set_response_notice(0);
    ui.set_response_kind(response_kind(text, content_type));
    ui.set_response_body(text.into());
    ui.invoke_response_view(true);
}

pub fn clear_response(ui: &Main) {
    ui.set_has_response(false);
    ui.invoke_response_view(true);
    ui.set_response_ready(false);
}

pub fn wire(ui: &Main) {
    let pending = Arc::new(Mutex::new(None::<Job>));
    let revisions = Arc::new(AtomicU64::new(0));
    let (wake, jobs) = mpsc::sync_channel(1);
    let weak = ui.as_weak();
    std::thread::spawn({
        let (pending, revisions) = (pending.clone(), revisions.clone());
        move || {
            while jobs.recv().is_ok() {
                let job = pending.lock().unwrap().take();
                let Some(job) = job else { continue };
                if revisions.load(Ordering::Relaxed) != job.revision {
                    continue;
                }
                let (display, notice) = response_display(&job.text, job.kind, job.automatic);
                let revisions = revisions.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if revisions.load(Ordering::Relaxed) != job.revision {
                        return;
                    }
                    ui.set_response_processing(false);
                    ui.set_response_pretty(display.into());
                    ui.set_response_notice(if job.automatic && notice == 2 { 0 } else { notice });
                    ui.set_response_ready(!job.automatic || notice != 2);
                    ui.set_response_mode(i32::from(notice != 2));
                });
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_response_view(move |automatic| {
        let Some(ui) = weak.upgrade() else { return };
        let revision = revisions.fetch_add(1, Ordering::Relaxed) + 1;
        *pending.lock().unwrap() = None;
        ui.set_response_processing(false);
        if automatic {
            ui.set_response_mode(0);
        }
        let text = ui.get_response_body();
        if !ui.get_has_response()
            || ui.get_response_kind() == 0
            || (automatic && (!ui.get_auto_beautify() || !small_text(&text)))
            || (!automatic && ui.get_response_mode() == 0)
        {
            ui.set_response_mode(0);
            return;
        }
        if ui.get_response_ready() {
            let fits = !automatic || small_text(&ui.get_response_pretty());
            ui.set_response_mode(i32::from(fits && ui.get_response_notice() != 2));
            return;
        }
        ui.set_response_mode(1);
        ui.set_response_processing(true);
        *pending.lock().unwrap() = Some(Job {
            text: text.to_string(),
            kind: ui.get_response_kind(),
            revision,
            automatic,
        });
        let _ = wake.try_send(());
    });
}

struct Job {
    text: String,
    kind: i32,
    revision: u64,
    automatic: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastapiclient_core::http::AUTO_TEXT_LIMIT;

    #[test]
    fn detects_only_json_and_xml_without_an_automatic_limit() {
        for (body, mime, expected) in [
            ("{}", "application/problem+json; charset=utf-8", 3),
            ("<a/>", "application/soap+xml", 4),
            ("[1]", "", 3),
            ("<a/>", "", 4),
            ("<!DOCTYPE html><html/>", "", 0),
            ("<html/>", "", 0),
            ("<p/>", "text/html", 0),
            ("<html/>", "application/xhtml+xml", 0),
            ("hello", "text/plain", 0),
        ] {
            assert_eq!(response_kind(body, mime), expected, "{body}: {mime}");
        }
        assert_eq!(response_kind(&"x".repeat(AUTO_TEXT_LIMIT + 1), "application/json"), 3);
    }
}
