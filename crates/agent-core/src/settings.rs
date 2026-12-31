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
//! own provider without touching the environment. A launch resolves, uses those values for
//! every turn, and reports what it resolved as a `Config` event; the API key stays off the wire.
//!
//! `SetSettings` from the GUI saves a new endpoint and model back into the same file through
//! `Settings::save`, leaving the saved API key alone, and the launch resolves again so the turns
//! after it drive the settings just saved.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The fields `.pi/settings.json` carries. Every one is optional: a field the file leaves
/// out, or carries blank or non-string, is answered by the environment instead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FileSettings {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    no_api_key: bool,
    auto_commit: Option<bool>,
}

/// One launch's resolved provider settings. Each value is present when it resolved from
/// either source and `None` when neither carries one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    auto_commit: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            base_url: None,
            model: None,
            api_key: None,
            auto_commit: true,
        }
    }
}

impl Settings {
    /// Resolve this workspace's provider settings: `.pi/settings.json` field by field,
    /// with each `AGENT_*` variable behind it.
    pub fn load() -> Self {
        let workspace = read_file();
        Self::from_files(workspace)
    }
    pub fn load_for(root:&Path)->Result<Self,String>{
        let dir=root.join(".pi");let path=dir.join("settings.json");
        if dir.symlink_metadata().is_ok_and(|m|!m.is_dir())||path.symlink_metadata().is_ok_and(|m|!m.is_file()){return Err("Research provider settings must be regular workspace files".into());}
        Ok(Self::from_files(read_file_at(&path)))
    }
    pub fn same_provider(&self, other:&Self)->bool{self.base_url==other.base_url&&self.model==other.model&&self.api_key==other.api_key}
    fn from_files(workspace:FileSettings)->Self{
        let global = read_global_file();
        let env_url = pick(None, "AGENT_BASE_URL");
        let base_url = workspace.base_url.clone().or(env_url.clone()).or(global.base_url.clone());
        // A credential is bound to its endpoint, not to whichever model happens
        // to be selected. Never borrow another provider's environment/global key.
        let api_key = if workspace.no_api_key { None } else {
            workspace.api_key.or_else(|| {
                if same_endpoint(base_url.as_deref(), env_url.as_deref()) { pick(None, "AGENT_API_KEY") } else { None }
            }).or_else(|| {
                if same_endpoint(base_url.as_deref(), global.base_url.as_deref()) { global.api_key } else { None }
            })
        };
        Settings {
            base_url,
            model: pick(workspace.model.as_deref(), "AGENT_MODEL").or(global.model),
            api_key,
            auto_commit: workspace.auto_commit.or(global.auto_commit).unwrap_or(true),
        }
    }

    /// The OpenAI-compatible endpoint the turns post to, `None` when nothing resolved.
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    /// Resolve the Director as one complete provider. Never reuse the Builder's
    /// credential, endpoint or model when a different preset has been selected.
    pub fn for_discovery(&self) -> Result<Self, String> {
        let Some(name) = workspace_field("director_preset") else { return Ok(self.clone()); };
        let home = std::env::var_os("HOME").ok_or("No home directory for Director presets")?;
        let path = PathBuf::from(home).join(".pi/presets.json");
        let text = std::fs::read_to_string(path).map_err(|_| format!("Director preset {name:?} is unavailable"))?;
        let presets: Value = serde_json::from_str(&text).map_err(|_| "Director presets are malformed")?;
        let preset = presets.as_array().and_then(|list| list.iter().find(|v| v["name"].as_str() == Some(&name)))
            .ok_or_else(|| format!("Director preset {name:?} no longer exists"))?;
        let base_url = string_field(preset, "base_url").ok_or("Director preset has no endpoint")?;
        let model = string_field(preset, "model").ok_or("Director preset has no model")?;
        Ok(Self { base_url: Some(base_url), model: Some(model),
            api_key: string_field(preset, "api_key"), auto_commit: self.auto_commit })
    }

    /// The model name the turns ask for, `None` when nothing resolved.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The API key the turns authenticate with, `None` when neither source carries one.
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    /// Whether verified accepted tasks should automatically commit locally (default `true`).
    pub fn auto_commit(&self) -> bool {
        self.auto_commit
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

/// Persist the workspace provider settings: write `base_url` and `model` into
/// `.pi/settings.json` beneath the workspace root, keeping every other field the file already
/// carries — the API key above all — exactly as it was. A blank value is not a setting: the key is
/// left out of the file, so the environment answers that field on the next resolve.
pub fn save(base_url: &str, model: &str) -> std::io::Result<()> {
    save_all(base_url, model, None, None, None, None)
}

/// Persist workspace provider settings including optional `api_key` and `auto_commit`.
///
/// Leaving `api_key` as `None` preserves the saved key; an explicit empty string records no key.
pub fn save_all(
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
    auto_commit: Option<bool>,
    verify_command: Option<&str>,
    director_preset: Option<&str>,
) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("no working directory"))?;

    let mut settings = existing_object(&path);
    let old = Settings::load();
    let key = provider_key_for_save(&old, base_url, model, api_key, &saved_presets());
    set_field(&mut settings, "base_url", Some(base_url));
    set_field(&mut settings, "model", Some(model));
    if let Some(key) = key {
        settings.insert("api_key".to_string(), key.map(Value::String).unwrap_or(Value::Null));
    }
    if director_preset.is_some() {
        set_field(&mut settings, "director_preset", director_preset);
        settings.remove("director_model");
    }
    if verify_command.is_some() { set_field(&mut settings, "verify_command", verify_command); }
    if let Some(enabled) = auto_commit {
        settings.insert("auto_commit".to_string(), Value::Bool(enabled));
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let contents = serde_json::to_string_pretty(&settings)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    // Write the new tuple privately and atomically: a worker cannot observe
    // the new endpoint paired with the previous credential.
    use std::io::Write;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; options.mode(0o600); }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(format!("{contents}\n").as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, &path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temp); }
    result
}

fn same_endpoint(a: Option<&str>, b: Option<&str>) -> bool {
    match (a,b) {
        (Some(a),Some(b)) => a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/'),
        _ => false,
    }
}
fn saved_presets() -> Value {
    std::env::var_os("HOME").and_then(|home| std::fs::read_to_string(PathBuf::from(home).join(".pi/presets.json")).ok())
        .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null)
}
/// None means preserve; Some(None) explicitly removes an old provider key.
/// Match a unique configured endpoint/model pair; ambiguous presets never guess.
fn provider_key_for_save(old: &Settings, base_url: &str, model: &str, key: Option<&str>, presets: &Value) -> Option<Option<String>> {
    if let Some(key) = key { return Some((!key.trim().is_empty()).then(||key.trim().to_owned())); }
    if same_endpoint(old.base_url(), Some(base_url)) && old.model()==Some(model.trim()) { return None; }
    let matches: Vec<_> = presets.as_array().into_iter().flatten().filter(|p|
        same_endpoint(p["base_url"].as_str(), Some(base_url)) && p["model"].as_str()==Some(model.trim())
    ).collect();
    if matches.len()==1 { return Some(string_field(matches[0],"api_key")); }
    if same_endpoint(old.base_url(),Some(base_url)) { None } else { Some(None) }
}

/// The fields the file at `path` already carries: an object's own keys, empty when there is no
/// readable file or it holds nothing that reads as an object. A file that cannot be read as an
/// object is unusable anyway, so replacing it is what a save is for.
fn existing_object(path: &Path) -> serde_json::Map<String, Value> {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return serde_json::Map::new();
    };

    match serde_json::from_str::<Value>(&contents) {
        Ok(Value::Object(fields)) => fields,
        Ok(_) => {
            eprintln!("agent-core: replacing {}: expected a JSON object of settings", path.display());
            serde_json::Map::new()
        }
        Err(err) => {
            eprintln!("agent-core: replacing malformed {}: {err}", path.display());
            serde_json::Map::new()
        }
    }
}

/// One field's saved value: the trimmed string when there is one, the key taken out of the file
/// otherwise so the environment answers that field instead of a blank one.
fn set_field(settings: &mut serde_json::Map<String, Value>, name: &str, value: Option<&str>) {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            settings.insert(name.to_string(), Value::String(value.to_string()));
        }
        None => {
            settings.remove(name);
        }
    }
}
/// The settings the workspace file carries, all absent when there is no readable one:
/// a missing file is the ordinary environment-only launch, not a problem worth reporting.
fn read_file() -> FileSettings {
    let Some(path) = path() else {
        return FileSettings::default();
    };
    read_file_at(&path)
}

fn read_global_file() -> FileSettings {
    let Some(home) = std::env::var_os("HOME") else {
        return FileSettings::default();
    };
    let path = PathBuf::from(home).join(".pi").join("settings.json");
    read_file_at(&path)
}

fn read_file_at(path: &Path) -> FileSettings {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FileSettings::default(),
        Err(err) => {
            eprintln!("agent-core: ignoring {}: {err}", path.display());
            return FileSettings::default();
        }
    };

    parse(&contents, path)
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
        no_api_key: value.get("api_key").is_some_and(Value::is_null),
        auto_commit: value["auto_commit"].as_bool(),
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

pub fn context_tokens() -> Option<usize> {
    path().and_then(|p|existing_object(&p).get("context_tokens")?.as_u64().map(|n|n as usize))
        .or_else(|| std::env::var("AGENT_CONTEXT_TOKENS").ok()?.parse().ok()).filter(|n|*n>0)
}

pub fn workspace_field(name: &str) -> Option<String> {
    let fields = existing_object(&path()?);
    let value = fields.get(name)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_string())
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
            no_api_key: false,
            auto_commit: None,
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

    #[test]
    fn a_saved_field_is_trimmed_and_a_blank_one_leaves_the_key_out() {
    let mut fields = serde_json::Map::new();
    set_field(&mut fields, "base_url", Some("  http://127.0.0.1:8080/v1 "));
    set_field(&mut fields, "model", Some("   "));
    set_field(&mut fields, "api_key", Some("sk-1"));

    let value = serde_json::to_value(fields).unwrap();
    assert_eq!(value["base_url"].as_str(), Some("http://127.0.0.1:8080/v1"), "a saved field is trimmed");
    assert_eq!(value.get("model"), None, "a blank field leaves the key out");
    assert_eq!(value["api_key"].as_str(), Some("sk-1"), "an untouched field stays as it was");
}

    #[test]
    fn a_blank_save_clears_a_field_that_was_already_saved() {
    let mut fields = serde_json::Map::new();
    set_field(&mut fields, "model", Some("strata-local"));
    set_field(&mut fields, "model", None);

    assert_eq!(serde_json::to_value(fields).unwrap().get("model"), None, "the saved model is gone");
}
}

#[cfg(test)]
mod provider_switch_tests {
    use super::*;
    #[test]
    fn switching_from_flash_to_qwen_uses_the_matching_preset_key() {
        let old=Settings{base_url:Some("http://flash/v1".into()),model:Some("flash".into()),api_key:Some("flash-key".into()),auto_commit:true};
        let presets=serde_json::json!([{"base_url":"http://qwen/v1/","model":"qwen","api_key":"qwen-key"}]);
        assert_eq!(provider_key_for_save(&old,"http://qwen/v1","qwen",None,&presets),Some(Some("qwen-key".into())));
        assert_eq!(provider_key_for_save(&old,"http://unknown/v1","unknown",None,&presets),Some(None));
        assert_eq!(provider_key_for_save(&old,"http://flash/v1","flash",None,&presets),None);
        assert_eq!(provider_key_for_save(&old,"http://qwen/v1","qwen",Some("manual"),&presets),Some(Some("manual".into())));
    }
}
