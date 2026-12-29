//! User settings in one TOML file under the XDG data dir (`~/.local/share/FastApiClient`).
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::files::{read_or_backup, write_atomic};

/// Folder name under the XDG data dir; `rename.sh` rewrites it.
pub const APP_DIR: &str = "FastApiClient";
pub const MIN_SIZE: (u32, u32) = (400, 300);
/// Upper bound for a hand-edited size; a huge value would fail at window creation.
pub const MAX_SIZE: u32 = 8192;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)] // older files keep loading when a field is added
pub struct Settings {
    /// "" follows the system locale; otherwise a gettext code such as "pt_BR".
    pub language: String,
    pub width: u32,
    pub height: u32,
    /// Top-left of the normal (not maximized) window; `None` lets the window manager choose.
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub maximized: bool,
    /// Id of the project that was selected when the app closed; "" for none.
    pub last_project: String,
    pub last_folder: Option<usize>,
    pub last_request: Option<usize>,
    /// Show JSON/XML responses re-indented as soon as they arrive.
    pub auto_beautify: bool,
    /// Spaces inserted for indentation in editors and request formatting.
    pub indent_spaces: u8,
    /// "" follows the system's light or dark mode; otherwise "light" or "dark".
    pub theme: String,
    pub openapi_enabled: bool,
    pub sidebar_width: f32,
    pub request_split: f32,
    /// Preferred height, in pixels, of the OpenAPI Source validation findings dock.
    pub source_findings_height: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            width: 1000,
            height: 700,
            x: None,
            y: None,
            maximized: false,
            last_project: String::new(),
            last_folder: None,
            last_request: None,
            auto_beautify: true,
            indent_spaces: 4,
            theme: String::new(),
            openapi_enabled: false,
            sidebar_width: 300.0,
            request_split: 0.5,
            source_findings_height: 150.0,
        }
    }
}

fn parse(text: &str) -> Result<Settings, toml::de::Error> {
    toml::from_str(text)
}

pub(crate) fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(APP_DIR)
}

fn path() -> PathBuf {
    data_dir().join("settings.toml")
}

impl Settings {
    pub fn load() -> std::io::Result<Self> {
        // The file is hand-edited; a bad one is moved aside so the next save() must not overwrite what the user wrote.
        let mut s = read_or_backup(&path(), |t| parse(t).map_err(|e| e.to_string()))?.0;
        s.normalize();
        Ok(s)
    }

    fn normalize(&mut self) {
        self.width = self.width.clamp(MIN_SIZE.0, MAX_SIZE);
        self.height = self.height.clamp(MIN_SIZE.1, MAX_SIZE);
        self.sidebar_width = if self.sidebar_width.is_finite() {
            self.sidebar_width.clamp(260.0, (MAX_SIZE - 592) as f32)
        } else {
            300.0
        };
        if !self.request_split.is_finite() || self.request_split <= 0.0 || self.request_split >= 1.0 {
            self.request_split = 0.5;
        }
        self.source_findings_height = if self.source_findings_height.is_finite() {
            self.source_findings_height.clamp(64.0, MAX_SIZE as f32)
        } else {
            150.0
        };
        if !matches!(self.indent_spaces, 2 | 4) {
            self.indent_spaces = 4;
        }
    }

    /// Atomic write so a crash can never leave a half-written file. On failure the app keeps working with the
    /// in-memory settings; the caller tells the user.
    pub fn save(&self) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        write_atomic(&path(), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_still_load() {
        let parsed: Settings = toml::from_str("width = 700").unwrap();
        assert_eq!((parsed.width, parsed.language.as_str()), (700, ""));
    }

    #[test]
    fn auto_beautify_defaults_on_and_roundtrips() {
        let old: Settings = toml::from_str("width = 700").unwrap();
        assert!(old.auto_beautify);
        let off: Settings = toml::from_str("auto_beautify = false").unwrap();
        assert!(!off.auto_beautify);
    }

    #[test]
    fn indent_spaces_defaults_to_four_and_roundtrips_both_choices() {
        assert_eq!(parse("width = 700").unwrap().indent_spaces, 4);
        for spaces in [2, 4] {
            let settings = Settings {
                indent_spaces: spaces,
                ..Settings::default()
            };
            let loaded = parse(&toml::to_string(&settings).unwrap()).unwrap();
            assert_eq!(loaded.indent_spaces, spaces);
        }
    }

    #[test]
    fn invalid_indent_spaces_fall_back_to_four() {
        for spaces in [0, 1, 3, 5, 8] {
            let mut settings = parse(&format!("indent_spaces = {spaces}")).unwrap();
            settings.normalize();
            assert_eq!(settings.indent_spaces, 4);
        }
    }

    #[test]
    fn theme_defaults_to_the_system_and_loads_when_set() {
        let old: Settings = toml::from_str("width = 700").unwrap();
        assert_eq!(old.theme, "");
        let dark: Settings = toml::from_str("theme = \"dark\"").unwrap();
        assert_eq!(dark.theme, "dark");
    }

    #[test]
    fn openapi_is_opt_in() {
        assert!(!parse("width = 700").unwrap().openapi_enabled);
        let enabled = parse("openapi_enabled = true").unwrap();
        assert!(parse(&toml::to_string(&enabled).unwrap()).unwrap().openapi_enabled);
    }

    #[test]
    fn last_selection_roundtrips_and_defaults_to_none() {
        let old: Settings = toml::from_str("width = 700").unwrap();
        assert_eq!(
            (old.last_project.as_str(), old.last_folder, old.last_request),
            ("", None, None)
        );
        let s = Settings {
            last_project: "abc-1".into(),
            last_folder: Some(2),
            last_request: Some(0),
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(
            (back.last_project.as_str(), back.last_folder, back.last_request),
            ("abc-1", Some(2), Some(0))
        );
    }

    #[test]
    fn invalid_file_is_an_error_not_defaults() {
        assert!(parse("width = \"wide\"").is_err());
    }

    #[test]
    fn window_size_is_clamped_both_ways() {
        let mut s: Settings = toml::from_str("width = 4000000000\nheight = 1").unwrap();
        s.normalize();
        assert_eq!((s.width, s.height), (MAX_SIZE, MIN_SIZE.1));
    }

    #[test]
    fn pane_preferences_default_and_roundtrip() {
        let old = parse("width = 700").unwrap();
        assert_eq!((old.sidebar_width, old.request_split), (300.0, 0.5));
        assert_eq!(old.source_findings_height, 150.0);
        let s = Settings {
            sidebar_width: 375.0,
            request_split: 0.65,
            source_findings_height: 240.0,
            ..Settings::default()
        };
        let back = parse(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!((back.sidebar_width, back.request_split), (375.0, 0.65));
        assert_eq!(back.source_findings_height, 240.0);
    }

    #[test]
    fn pane_preferences_reject_invalid_values() {
        for invalid in ["nan", "inf", "-inf", "-1", "0", "1", "2"] {
            let mut s = parse(&format!(
                "sidebar_width = {invalid}\nrequest_split = {invalid}\nsource_findings_height = {invalid}"
            ))
            .unwrap();
            s.normalize();
            assert_eq!(s.request_split, 0.5);
            assert_eq!(
                s.source_findings_height,
                if invalid == "nan" || invalid == "inf" || invalid == "-inf" {
                    150.0
                } else {
                    64.0
                }
            );
            assert_eq!(
                s.sidebar_width,
                if invalid.ends_with("inf") || invalid == "nan" {
                    300.0
                } else {
                    260.0
                }
            );
        }
        let mut s = Settings {
            sidebar_width: 100_000.0,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.sidebar_width, (MAX_SIZE - 592) as f32);
        let mut s = Settings {
            source_findings_height: 100_000.0,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.source_findings_height, MAX_SIZE as f32);
    }
}
