//! Export and import of project files, driven by the Transfer dialog.
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use fastapiclient_core::{
    contract::{self, Blocker},
    exchange::{self, ImportError},
    insomnia,
    model::Project,
    openapi, openapi_html,
};
use slint::{ComponentHandle, Model};

use crate::{Ctx, ExportRow, Main, flush, refresh, save};

/// Bound the read itself: metadata length can be stale or absent.
const MAX_IMPORT: u64 = 16 * 1024 * 1024;
static IMPORT_GENERATION: AtomicU64 = AtomicU64::new(0);

fn read_import(path: &Path) -> std::io::Result<String> {
    let file = fs::OpenOptions::new()
        .read(true)
        // Linux O_NONBLOCK: opening a named pipe must not wait for a writer before we can reject it.
        .custom_flags(0o4000)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut text = String::new();
    file.take(MAX_IMPORT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_IMPORT {
        return Err(std::io::Error::other("file too large"));
    }
    Ok(text)
}

fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|ch| if ch.is_alphanumeric() || ch == '-' { ch } else { '_' })
        .collect();
    if stem.trim_matches('_').is_empty() {
        "project".into()
    } else {
        stem
    }
}

/// `mode`: 0 export, 1 import. Clears the last message; export lists the projects (the selected one ticked) and
/// suggests the home folder, import starts on the FastApiClient format.
pub fn prepare(ui: &Main, c: &Ctx, mode: i32) {
    IMPORT_GENERATION.fetch_add(1, Ordering::SeqCst);
    ui.set_transfer_mode(mode);
    ui.set_transfer_kind(-1);
    ui.set_transfer_format(0);
    ui.set_transfer_count(0);
    ui.set_transfer_ready(0);
    ui.set_transfer_unsupported(0);
    ui.set_transfer_picking(false);
    ui.set_transfer_html_path(String::new().into());
    // Secrets are chosen for one export at a time, never carried over to the next.
    ui.set_transfer_include(false);
    let mut path = String::new();
    if mode == 0 {
        let app = c.app.borrow();
        let current = app.ws.sel.map(|s| s.project);
        let rows: Vec<ExportRow> = app
            .ws
            .projects
            .iter()
            .enumerate()
            .map(|(i, p)| ExportRow {
                name: p.name.clone().into(),
                checked: Some(i) == current,
            })
            .collect();
        ui.set_transfer_selected(rows.iter().filter(|r| r.checked).count() as i32);
        c.export_rows.set_vec(rows);
        path = "~/".into();
    }
    ui.set_transfer_path(path.into());
}

/// A project was ticked or unticked in the export list.
pub fn toggled(ui: &Main, c: &Ctx, index: i32, on: bool) {
    ui.set_transfer_html_path(String::new().into());
    if let Ok(i) = usize::try_from(index)
        && let Some(mut row) = c.export_rows.row_data(i)
    {
        row.checked = on;
        c.export_rows.set_row_data(i, row);
    }
    ui.set_transfer_selected(c.export_rows.iter().filter(|r| r.checked).count() as i32);
}

/// Opens the desktop's chooser (through the xdg-desktop-portal, so it also works inside the Flatpak) and puts the
/// chosen path in the dialog: a folder for an export, a file for an import. The chooser blocks, so it runs on a thread.
pub fn browse(ui: &Main) {
    if ui.get_transfer_picking() {
        return;
    }
    ui.set_transfer_picking(true);
    let folder = ui.get_transfer_mode() == 0;
    let typed = expand(ui.get_transfer_path().trim());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new();
        // Start where the typed path points, if that folder exists. No title or filter: the portal's own, translated
        // ones are used, and an Insomnia export may end in .yaml, .yml or nothing.
        let start = if folder && typed.is_dir() {
            Some(typed.as_path())
        } else {
            typed.parent().filter(|d| d.is_dir())
        };
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        let picked = if folder {
            dialog.pick_folder()
        } else {
            dialog.pick_file()
        };
        let _ = slint::invoke_from_event_loop(move || {
            let ui = weak.unwrap();
            ui.set_transfer_picking(false);
            if let Some(path) = picked {
                ui.set_transfer_path(path.display().to_string().into());
                // The message of an earlier attempt no longer describes this choice.
                ui.set_transfer_kind(-1);
            }
        });
    });
}

fn report(ui: &Main, kind: i32, detail: &str) {
    ui.set_transfer_kind(kind);
    ui.set_transfer_detail(detail.into());
}

pub fn run(ui: &Main, c: &Ctx) {
    if ui.get_transfer_picking() {
        return;
    }
    let exporting = ui.get_transfer_mode() == 0;
    let typed = ui.get_transfer_path();
    if typed.trim().is_empty() {
        // 15: no folder, 3: no file.
        return report(ui, if exporting { 15 } else { 3 }, "");
    }
    let path = expand(typed.trim());
    // What the editor holds is part of the project, whichever way the file goes.
    flush(ui, c);
    if exporting {
        ui.set_transfer_html_path(String::new().into());
        match ui.get_transfer_format() {
            0 => export(ui, c, &path),
            format => export_contract(ui, c, &path, format),
        }
    } else {
        import_async(ui, &path, ui.get_transfer_format());
    }
}

/// The file of each name in `dir`, in the same order; `Err(file name)` for the first one two projects would share
/// (they are told apart only by name, and a clash would make the second overwrite the first).
fn plan(dir: &Path, names: &[&str]) -> Result<Vec<PathBuf>, String> {
    plan_with_extension(dir, names, "fastapiclient.json")
}

fn plan_with_extension(dir: &Path, names: &[&str], extension: &str) -> Result<Vec<PathBuf>, String> {
    let mut seen = HashSet::new();
    names
        .iter()
        .map(|name| {
            let file = format!("{}.{}", file_stem(name), extension);
            if seen.insert(file.clone()) {
                Ok(dir.join(file))
            } else {
                Err(file)
            }
        })
        .collect()
}

/// `format`: 1 HTML documentation, 2 OpenAPI JSON, 3 OpenAPI YAML.
fn export_contract(ui: &Main, c: &Ctx, dir: &Path, format: i32) {
    let files: Result<Vec<(PathBuf, String)>, String> = {
        let app = c.app.borrow();
        let selected: Vec<&Project> = app
            .ws
            .projects
            .iter()
            .zip(c.export_rows.iter())
            .filter(|(_, row)| row.checked)
            .map(|(project, _)| project)
            .collect();
        if selected.iter().any(|project| project.openapi.is_none()) {
            return report(ui, 23, "");
        }
        // Publication comes from the applied contract only, and only while it is the one on screen and valid.
        for project in &selected {
            match contract::blocker(project) {
                Some(Blocker::Draft) => return report(ui, 25, &project.name),
                Some(Blocker::UnsupportedVersion) => return report(ui, 26, &project.name),
                None => {}
            }
        }
        let names: Vec<&str> = selected.iter().map(|project| project.name.as_str()).collect();
        let extension = ["html", "openapi.json", "openapi.yaml"][(format.clamp(1, 3) - 1) as usize];
        plan_with_extension(dir, &names, extension).map(|paths| {
            paths
                .into_iter()
                .zip(selected.iter().map(|project| match format {
                    2 => openapi::export(project, "json").unwrap_or_default(),
                    3 => openapi::export(project, "yaml").unwrap_or_default(),
                    _ => openapi_html::render(project.openapi.as_ref().unwrap()),
                }))
                .collect()
        })
    };
    let files = match files {
        Ok(files) => files,
        Err(file) => return report(ui, 14, &file),
    };
    if files.is_empty() {
        return;
    }
    match write_all(&files) {
        Err(Failure::Exists(file)) => report(ui, 14, &file),
        Err(Failure::Io(error)) => report(ui, 5, &error),
        Ok(()) => {
            let first = files[0].0.canonicalize().unwrap_or_else(|_| files[0].0.clone());
            if format == 1 {
                ui.set_transfer_html_path(first.display().to_string().into());
            }
            if files.len() == 1 {
                report(ui, 1, &files[0].0.display().to_string());
            } else {
                ui.set_transfer_count(files.len() as i32);
                report(ui, 13, &dir.display().to_string());
            }
        }
    }
}

pub fn open_html(ui: &Main) {
    let path = ui.get_transfer_html_path();
    if path.is_empty() {
        return;
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .and_then(|mut child| child.wait())
            .and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other(format!("xdg-open exited with {status}")))
                }
            });
        if let Err(error) = result {
            let detail = error.to_string();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade()
                    && ui.get_transfer_open()
                    && ui.get_transfer_html_path() == path
                {
                    report(&ui, 24, &detail);
                }
            });
        }
    });
}

enum Failure {
    /// A file of the export is already there (its name); nothing was written.
    Exists(String),
    Io(String),
}

/// Writes every file or none. An existing file is never replaced, and 0600 because a full export holds secrets.
fn write_all(files: &[(PathBuf, String)]) -> Result<(), Failure> {
    let name = |p: &Path| {
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    if let Some((path, _)) = files.iter().find(|(p, _)| p.exists()) {
        return Err(Failure::Exists(name(path)));
    }
    let mut created: Vec<&Path> = vec![];
    for (path, text) in files {
        // `create_new` again: the file may have appeared since the check above.
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .and_then(|mut f| {
                created.push(path);
                f.write_all(text.as_bytes())
            });
        if let Err(e) = written {
            // Do not leave half an export behind.
            for done in &created {
                let _ = fs::remove_file(done);
            }
            return Err(match e.kind() {
                ErrorKind::AlreadyExists => Failure::Exists(name(path)),
                _ => Failure::Io(e.to_string()),
            });
        }
    }
    Ok(())
}

/// One file per ticked project, in the folder `dir`.
fn export(ui: &Main, c: &Ctx, dir: &Path) {
    let include = ui.get_transfer_include();
    let files: Vec<(PathBuf, String)> = {
        let app = c.app.borrow();
        let ticked: Vec<&Project> = app
            .ws
            .projects
            .iter()
            .zip(c.export_rows.iter())
            .filter(|(_, row)| row.checked)
            .map(|(project, _)| project)
            .collect();
        let names: Vec<&str> = ticked.iter().map(|p| p.name.as_str()).collect();
        match plan(dir, &names) {
            Ok(paths) => paths
                .into_iter()
                .zip(ticked.iter().map(|p| exchange::export(p, include)))
                .collect(),
            Err(file) => return report(ui, 14, &file),
        }
    };
    if files.is_empty() {
        return;
    }
    match write_all(&files) {
        Err(Failure::Exists(file)) => report(ui, 14, &file),
        Err(Failure::Io(e)) => report(ui, 5, &e),
        Ok(()) if files.len() == 1 => report(ui, 1, &files[0].0.display().to_string()),
        Ok(()) => {
            ui.set_transfer_count(files.len() as i32);
            report(ui, 13, &dir.display().to_string());
        }
    }
}

fn import_payload(text: &str, format: i32) -> serde_json::Value {
    let parsed = if format == 1 {
        insomnia::import_counting(text).map(|(project, dropped)| (vec![project], dropped, None))
    } else if format == 2 {
        fastapiclient_core::openapi::import(text)
            .map(|(project, ready, missing, unsupported)| (vec![project], 0, Some((ready, missing, unsupported))))
    } else {
        exchange::import(text).map(|projects| (projects, 0, None))
    };
    match parsed {
        Ok((projects, dropped, summary)) => serde_json::json!({
            "projects": projects,
            "dropped": dropped,
            "summary": summary,
            "format": format
        }),
        Err(ImportError::Invalid(detail)) => {
            serde_json::json!({"kind": if format == 1 { 11 } else if format == 2 { 21 } else { 8 }, "detail": detail})
        }
        Err(ImportError::NotAProject) => {
            serde_json::json!({"kind": if format == 1 { 10 } else if format == 2 { 22 } else { 7 }, "detail": ""})
        }
        Err(ImportError::TooNew(_)) => serde_json::json!({"kind": 9, "detail": ""}),
        Err(ImportError::EnvironmentHeaders) => serde_json::json!({"kind": 16, "detail": ""}),
        Err(ImportError::UnsupportedOpenApi(version)) => serde_json::json!({"kind": 19, "detail": version}),
    }
}

fn import_async(ui: &Main, path: &Path, format: i32) {
    let generation = IMPORT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let weak = ui.as_weak();
    let path = path.to_owned();
    ui.set_transfer_kind(-1);
    ui.set_transfer_picking(true);
    std::thread::spawn(move || {
        let payload = match read_import(&path) {
            Ok(text) => import_payload(&text, format),
            Err(error) => serde_json::json!({"kind": 6, "detail": error.to_string()}),
        };
        let result = serde_json::to_string(&payload).unwrap_or_else(|error| {
            serde_json::to_string(&serde_json::json!({"kind": 8, "detail": error.to_string()})).unwrap()
        });
        let _ = slint::invoke_from_event_loop(move || {
            if IMPORT_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_transfer_picking(false);
                if ui.get_transfer_open() {
                    ui.invoke_transfer_complete(result.into());
                }
            }
        });
    });
}

pub fn complete(ui: &Main, c: &Ctx, result: &str) {
    let payload: serde_json::Value = match serde_json::from_str(result) {
        Ok(value) => value,
        Err(error) => return report(ui, 8, &error.to_string()),
    };
    if let Some(kind) = payload.get("kind").and_then(serde_json::Value::as_i64) {
        return report(
            ui,
            kind as i32,
            payload.get("detail").and_then(serde_json::Value::as_str).unwrap_or(""),
        );
    }
    let projects: Vec<Project> = match serde_json::from_value(payload["projects"].clone()) {
        Ok(projects) => projects,
        Err(error) => return report(ui, 8, &error.to_string()),
    };
    let dropped = payload.get("dropped").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
    let summary = payload
        .get("summary")
        .filter(|value| !value.is_null())
        .and_then(|value| {
            Some((
                value.get(0)?.as_u64()? as usize,
                value.get(1)?.as_u64()? as usize,
                value.get(2)?.as_u64()? as usize,
            ))
        });
    let count = projects.len();
    let first = projects.first().map(|p| p.name.clone()).unwrap_or_default();
    {
        let mut app = c.app.borrow_mut();
        for project in projects {
            let i = app.ws.import_project(project);
            if app.persist {
                save(ui, &mut app, i);
            }
        }
    }
    refresh(ui, c, true);
    if !ui.get_save_error().is_empty() {
        return report(ui, 5, &ui.get_save_error());
    }
    if dropped > 0 {
        ui.set_transfer_count(dropped as i32);
        report(ui, if dropped == 1 { 17 } else { 18 }, &first);
    } else if let Some((ready, missing, unsupported)) = summary {
        ui.set_transfer_count(missing as i32);
        ui.set_transfer_ready(ready as i32);
        ui.set_transfer_unsupported(unsupported as i32);
        report(ui, 20, &first);
    } else if count == 1 {
        report(ui, 2, &first);
    } else {
        report(ui, 12, &count.to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use fastapiclient_core::model::new_id;

    use super::*;

    #[test]
    fn import_reads_only_regular_utf8_files_within_the_limit() {
        let dir = std::env::temp_dir().join(format!("fac-import-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("project.json");
        fs::write(&file, "猫").unwrap();
        assert_eq!(read_import(&file).unwrap(), "猫");
        fs::write(&file, [0xff]).unwrap();
        assert_eq!(read_import(&file).unwrap_err().kind(), ErrorKind::InvalidData);
        fs::write(&file, " ".repeat(MAX_IMPORT as usize)).unwrap();
        assert_eq!(read_import(&file).unwrap().len(), MAX_IMPORT as usize);
        fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        assert!(read_import(&file).unwrap_err().to_string().contains("too large"));
        assert!(read_import(&dir).is_err());
        assert!(read_import(Path::new("/dev/zero")).is_err());
        let fifo = dir.join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(read_import(&fifo).unwrap_err().to_string().contains("regular file"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn suggested_file_names_are_safe() {
        assert_eq!(file_stem("Payments v2"), "Payments_v2");
        assert_eq!(file_stem("../../etc"), "______etc");
        assert_eq!(file_stem("///"), "project");
        assert_eq!(file_stem(""), "project");
    }

    #[test]
    fn only_a_leading_tilde_is_expanded() {
        assert_eq!(expand("/tmp/a~/b"), PathBuf::from("/tmp/a~/b"));
        assert_eq!(expand("relative.json"), PathBuf::from("relative.json"));
    }

    #[test]
    fn each_project_gets_its_own_file_and_a_clash_is_reported() {
        let dir = Path::new("/out");
        let paths = plan(dir, &["Shop", "Pay ments"]).unwrap();
        assert_eq!(
            paths,
            [
                PathBuf::from("/out/Shop.fastapiclient.json"),
                PathBuf::from("/out/Pay_ments.fastapiclient.json")
            ]
        );
        assert_eq!(
            plan_with_extension(dir, &["Shop"], "html").unwrap(),
            [PathBuf::from("/out/Shop.html")]
        );
        // "A/B" and "A_B" both become A_B: the second would replace the first.
        assert_eq!(plan(dir, &["A/B", "A_B"]), Err("A_B.fastapiclient.json".to_string()));
    }

    #[test]
    fn an_export_writes_every_file_or_none() {
        let dir = std::env::temp_dir().join(format!("fac-export-{}", new_id()));
        fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.json"), dir.join("b.json"));
        let files = [(a.clone(), "one".to_string()), (b.clone(), "two".to_string())];
        assert!(write_all(&files).is_ok());
        assert_eq!(fs::read_to_string(&b).unwrap(), "two");
        assert_eq!(fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o600);

        // `a` exists now: a new file listed before it must not be written either, and `a` keeps its content.
        let c = dir.join("c.json");
        let again = [(c.clone(), "new".to_string()), (a.clone(), "changed".to_string())];
        assert!(matches!(write_all(&again), Err(Failure::Exists(n)) if n == "a.json"));
        assert!(!c.exists());
        assert_eq!(fs::read_to_string(&a).unwrap(), "one");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_folder_is_an_io_error_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("fac-missing-{}", new_id()));
        let files = [(dir.join("a.json"), "x".to_string())];
        assert!(matches!(write_all(&files), Err(Failure::Io(_))));
    }
}
