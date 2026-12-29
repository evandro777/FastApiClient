//! The worker waits on a reply channel; selecting another request drops it immediately.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use fastapiclient_core::{
    http::{CancelHandle, Error},
    resolve::Prompt,
};

use crate::Main;

/// (project id, question label): an answer typed for one project, perhaps a password, is never offered to another.
type Question = (String, String);

#[derive(Default)]
pub struct Dialogs {
    pending: Mutex<Option<(u64, Question, mpsc::Sender<String>)>>,
    last_answers: Mutex<HashMap<Question, String>>,
}

impl Dialogs {
    pub fn cancel(&self) {
        self.pending.lock().unwrap().take();
    }

    pub fn reply(&self, generation: u64, answer: Option<String>) {
        if let Some((started, question, tx)) = self.pending.lock().unwrap().take()
            && started == generation
            && let Some(answer) = answer
        {
            self.last_answers.lock().unwrap().insert(question, answer.clone());
            let _ = tx.send(answer);
        }
    }

    fn remembered_or_default(&self, question: &Question, spec: &Prompt) -> String {
        self.last_answers
            .lock()
            .unwrap()
            .get(question)
            .cloned()
            .unwrap_or_else(|| spec.default.clone())
    }

    pub fn ask(
        self: &Arc<Self>,
        weak: &slint::Weak<Main>,
        view: (&Arc<AtomicU64>, u64),
        cancel: &CancelHandle,
        project: &str,
        spec: Prompt,
        file: bool,
    ) -> Result<String, Error> {
        let (tx, rx) = mpsc::channel();
        let question = (project.to_owned(), spec.label.clone());
        let default = self.remembered_or_default(&question, &spec);
        let (view, started) = view;
        let (dialogs, weak) = (self.clone(), weak.clone());
        let generation = view.clone();
        let send = cancel.clone();
        slint::invoke_from_event_loop(move || {
            if send.is_cancelled() || generation.load(Ordering::SeqCst) != started {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            *dialogs.pending.lock().unwrap() = Some((started, question, tx));
            ui.set_send_phase(if file { 3 } else { 2 });
            ui.set_send_method("".into());
            ui.set_send_host("".into());
            if file {
                ui.set_send_file_path(spec.label.into());
                ui.set_send_file_host(spec.description.into());
            } else {
                ui.set_send_prompt_title(spec.label.into());
                ui.set_send_prompt_description(spec.description.into());
            }
            ui.set_prompt_text(default.into());
            ui.set_prompt_kind(if file { 8 } else { 9 });
            ui.set_prompt_open(true);
        })
        .map_err(|_| Error::Cancelled)?;
        // No answer: the user dismissed the question (silent), or had moved on so it was withdrawn or never shown.
        rx.recv().map_err(|_| {
            if !cancel.is_cancelled() && view.load(Ordering::SeqCst) != started {
                Error::NeedsInput
            } else {
                Error::Cancelled
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(project: &str, label: &str) -> Question {
        (project.into(), label.into())
    }

    #[test]
    fn empty_answers_cancel_and_stale_replies_release_the_waiter() {
        let dialogs = Dialogs::default();
        for (generation, answer, expected) in [
            (1, Some(String::new()), Some(String::new())),
            (1, None, None),
            (2, Some("stale".into()), None),
        ] {
            let (tx, rx) = mpsc::channel();
            *dialogs.pending.lock().unwrap() = Some((1, question("p", "label"), tx));
            dialogs.reply(generation, answer);
            assert_eq!(rx.recv().ok(), expected);
        }
        let (tx, rx) = mpsc::channel();
        *dialogs.pending.lock().unwrap() = Some((1, question("p", "label"), tx));
        dialogs.cancel();
        assert!(rx.recv().is_err());
        dialogs.reply(1, Some("too late".into()));
    }

    #[test]
    fn accepted_answers_are_remembered_per_project_and_label_for_the_session() {
        let dialogs = Dialogs::default();
        let spec = Prompt {
            label: "Process ID".into(),
            description: String::new(),
            default: "default-id".into(),
        };
        let asked = question("one", "Process ID");
        assert_eq!(dialogs.remembered_or_default(&asked, &spec), "default-id");

        let (tx, rx) = mpsc::channel();
        *dialogs.pending.lock().unwrap() = Some((1, asked.clone(), tx));
        dialogs.reply(1, Some("12345".into()));
        assert_eq!(rx.recv().unwrap(), "12345");
        assert_eq!(dialogs.remembered_or_default(&asked, &spec), "12345");

        for other in [question("one", "Account ID"), question("two", "Process ID")] {
            assert_eq!(dialogs.remembered_or_default(&other, &spec), "default-id", "{other:?}");
        }
    }
}
