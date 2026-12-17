//! Per-workspace provider settings: where one launch finds the endpoint, model, and API
//! key it drives its turns with.
//!
//! `.pi/settings.json` under the workspace root (the directory the agent process was
//! started in) is the workspace's own record of its provider:
//!
//! ```json
//! { "base_url": "http://127.0.0.1:8080/v1", "model": "strata-local", "api_key": "sk-..." }
//! ```
//!
//! Every field falls back to its `AGENT_*` variable — `AGENT_BASE_URL`, `AGENT_MODEL`,
//! `AGENT_API_KEY` — when the file is absent, unreadable, malformed, or simply leaves that
//! field out, so an environment-only launch keeps working and one workspace can carry its
//! own provider without touching the environment. A launch resolves once, uses those
//! values for every turn, and reports what it resolved as a `Config` event; the API key
//! stays off the wire.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The fields `.pi/settings.json` carries. Every one is optional: a field the file leaves
/// out, or carries blank or non-string, is answered by the environment instead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FileSettings {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
}

/// One launch's resolved provider settings. Each value is present when it resolved from
/// either source and `None` when neither carries one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
}

impl Settings {
    /// Resolve this workspace's provider settings: `.pi/settings.json` field by field,
    /// with each `AGENT_*` variable behind it.
    pub fn load() -> Self {
        let file = read_file();

        Settings {
            base_url: pick(file.base_url.as_deref(), "AGENT_BASE_URL"),
            model: pick(file.model.as_deref(), "AGENT_MODEL"),
            api_key: pick(file.api_key.as_deref(), "AGENT_API_KEY"),
        }
    }

    /// The OpenAI-compatible endpoint the turns post to, `None` when nothing resolved.
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    /// The model name the turns ask for, `None` when nothing resolved.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The API key the turns authenticate with, `None` when neither source carries one.
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }
}

/// `.pi/settings.json` beneath the workspace root, or `None` when there is no working
/// directory to hang it under.
fn path() -> Option<PathBuf> {
    match std::env::current_dir() {
        Ok(root) => Some(root.join(".pi").join("settings.json")),
        Err(_) => None,
    }
}

/// The settings the workspace file carries, all absent when there is no readable one:
/// a missing file is the ordinary environment-only launch, not a problem worth reporting.
fn read_file() -> FileSettings {
    let Some(path) = path() else {
        return FileSettings::default();
    };

    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FileSettings::default(),
        Err(err) => {
            eprintln!("agent-core: ignoring {}: {err}", path.display());
            return FileSettings::default();
        }
    };

    parse(&contents, &path)
}

/// Parse one settings file: an object's string fields are its settings, and anything else
/// is reported and read as no settings at all so the environment answers every field.
fn parse(contents: &str, path: &Path) -> FileSettings {
    let value: Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(err) => {
            eprintln!("agent-core: ignoring malformed {}: {err}", path.display());
            return FileSettings::default();
        }
    };

    if !value.is_object() {
        eprintln!("agent-core: ignoring {}: expected a JSON object of settings", path.display());
        return FileSettings::default();
    }

    FileSettings {
        base_url: string_field(&value, "base_url"),
        model: string_field(&value, "model"),
        api_key: string_field(&value, "api_key"),
    }
}

/// One field's string value, `None` when the file carries nothing usable under that name.
fn string_field(settings: &Value, name: &str) -> Option<String> {
    settings[name].as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_string)
}

/// One field's value: the file's string when it carries one, the environment's otherwise.
/// Both sources are trimmed, and a blank value from either is not a setting.
fn pick(from_file: Option<&str>, variable: &str) -> Option<String> {
    let from_file = from_file.map(str::trim).filter(|value| !value.is_empty());
    let from_env = std::env::var(variable).ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty());

    from_file.map(str::to_string).or(from_env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_field_wins_over_the_environment() {
        assert_eq!(pick(Some("http://file/v1"), "AGENT_BASE_URL").as_deref(), Some("http://file/v1"));
    }

    #[test]
    fn a_blank_file_field_leaves_the_variable_to_answer() {
    // No such variable is set in this process, so a blank file field leaves it unset.
    assert_eq!(pick(Some("   "), "AGENT_BASE_URL_UNSET_IN_TESTS"), None, "a blank field is not a setting");
}

    #[test]
    fn a_settings_object_reads_its_three_fields() {
        let file = parse(
            r#"{"base_url":"http://127.0.0.1:8080/v1","model":"strata-local","api_key":"sk-1"}"#,
            Path::new(".pi/settings.json"),
        );
        assert_eq!(file, FileSettings {
            base_url: Some("http://127.0.0.1:8080/v1".to_string()),
            model: Some("strata-local".to_string()),
            api_key: Some("sk-1".to_string()),
        });
    }

    #[test]
    fn unknown_and_non_string_fields_are_not_settings() {
        let file = parse(r#"{"base_url":" http://127.0.0.1:8080/v1 ","model":42,"other":"x"}"#, Path::new(".pi/settings.json"));
        assert_eq!(file.base_url.as_deref(), Some("http://127.0.0.1:8080/v1"), "a string field is trimmed");
        assert_eq!(file.model, None, "a non-string field is not a setting");
        assert_eq!(file.api_key, None, "an absent field stays absent");
    }

    #[test]
    fn malformed_and_non_object_files_read_as_no_settings() {
        assert_eq!(parse("{not json", Path::new(".pi/settings.json")), FileSettings::default());
        assert_eq!(parse("[\"base_url\"]", Path::new(".pi/settings.json")), FileSettings::default());
    }
}
