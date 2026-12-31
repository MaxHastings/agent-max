//! Persistence for global user preferences (`~/.pi/workspaces.json` and `~/.pi/presets.json`)
//! and instant, workspace-jailed read-only file browsing for the GUI's Files tab.

use std::path::{Path, PathBuf};
use serde_json::{json, Value};

fn pi_home_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi").join(name))
}

pub const DEFAULT_SIDEBAR_WIDTH: u32 = 248;
pub const MIN_SIDEBAR_WIDTH: u32 = 180;
pub const MAX_SIDEBAR_WIDTH: u32 = 480;

/// Sidebar geometry is application-wide rather than workspace-specific. Clamp values read from
/// disk before they reach CSS so a corrupt preference cannot hide the workbench controls.
pub fn load_sidebar_layout() -> (u32, bool) {
    pi_home_file("sidebar.json")
        .map(|path| load_sidebar_layout_at(&path))
        .unwrap_or((DEFAULT_SIDEBAR_WIDTH, false))
}

fn load_sidebar_layout_at(path: &Path) -> (u32, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (DEFAULT_SIDEBAR_WIDTH, false);
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return (DEFAULT_SIDEBAR_WIDTH, false);
    };
    let width = value["width"].as_u64().unwrap_or(u64::from(DEFAULT_SIDEBAR_WIDTH));
    let width = width.clamp(u64::from(MIN_SIDEBAR_WIDTH), u64::from(MAX_SIDEBAR_WIDTH)) as u32;
    (width, value["collapsed"].as_bool().unwrap_or(false))
}

/// Save only the completed gesture or explicit collapse/expand action. Intermediate drag frames
/// stay in the web view, so streaming repaints cannot reset an in-progress resize.
pub fn save_sidebar_layout(width: u32, collapsed: bool) -> std::io::Result<()> {
    let path = pi_home_file("sidebar.json").ok_or_else(|| std::io::Error::other("No home directory"))?;
    save_sidebar_layout_at(&path, width, collapsed)
}

fn save_sidebar_layout_at(path: &Path, width: u32, collapsed: bool) -> std::io::Result<()> {
    if path.symlink_metadata().is_ok_and(|metadata| !metadata.is_file()) {
        return Err(std::io::Error::other("Sidebar preference must be a regular file"));
    }
    let width = width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
    let parent = path.parent().ok_or_else(|| std::io::Error::other("Missing preference directory"))?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".sidebar-{}-{}.tmp", std::process::id(), protocol::evidence::timestamp()));
    let body = serde_json::to_string_pretty(&json!({"width": width, "collapsed": collapsed}))
        .map_err(std::io::Error::other)? + "\n";
    let result = (|| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

const DRAFT_LIMIT: usize = 1_048_576;

pub fn load_composer_drafts() -> Vec<(String, String)> {
    pi_home_file("composer-drafts.json").map(|path| load_composer_drafts_at(&path)).unwrap_or_default()
}

fn load_composer_drafts_at(path: &Path) -> Vec<(String, String)> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= DRAFT_LIMIT as u64) {
        return Vec::new();
    }
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

pub fn save_composer_drafts(entries: &Value) -> std::io::Result<()> {
    let path = pi_home_file("composer-drafts.json").ok_or_else(|| std::io::Error::other("No home directory"))?;
    save_composer_drafts_at(&path, entries)
}

fn save_composer_drafts_at(path: &Path, entries: &Value) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let pairs: Vec<(String, String)> = serde_json::from_value(entries.clone()).map_err(std::io::Error::other)?;
    if pairs.len() > 64 || pairs.iter().any(|(key, text)| key.len() > 8192 || text.len() > 200_000) {
        return Err(std::io::Error::other("Composer draft exceeds local limits"));
    }
    let body = serde_json::to_vec(&pairs).map_err(std::io::Error::other)?;
    if body.len() > DRAFT_LIMIT { return Err(std::io::Error::other("Too many composer drafts")); }
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::other("Draft preferences must be a regular file"));
    }
    let parent = path.parent().ok_or_else(|| std::io::Error::other("Missing preference directory"))?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".composer-{}-{}.tmp", std::process::id(), protocol::evidence::timestamp()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(&body)?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(temp); }
    result
}

pub fn load_recent_workspaces() -> Vec<PathBuf> {
    let Some(path) = pi_home_file("workspaces.json") else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&text) else {
        return Vec::new();
    };
    {
        let mut paths=Vec::new();
        for path in list {
            if let Ok(path)=protocol::desk::workspace_identity(Path::new(&path)){
                if path.is_dir()&&!protocol::desk::is_desk(&path)&&!paths.contains(&path)&&std::env::var_os("HOME").and_then(|h|PathBuf::from(h).canonicalize().ok()).as_ref()!=Some(&path){paths.push(path);}
            }
        }
        paths
    }
}

pub fn record_recent_workspace(list: &mut Vec<PathBuf>, dir: &Path) {
    if protocol::desk::is_desk(dir) { return; }
    if let Err(error)=register_new_workspace(list,dir){
        // The open workspace remains usable even if its registry cannot be saved.
        eprintln!("Could not persist workspace registry: {error}");
        list.retain(|p|p!=dir);list.insert(0,dir.to_owned());
    }
}

/// Register a newly created folder without replacing or losing unavailable entries.
/// A failure is reported to the caller rather than claiming registration succeeded.
pub fn register_new_workspace(list:&mut Vec<PathBuf>, dir:&Path)->std::io::Result<()> {
    let path=pi_home_file("workspaces.json").ok_or_else(||std::io::Error::other("No home directory"))?;
    register_workspace_at(&path,list,dir)
}
pub fn register_existing_workspace(list:&mut Vec<PathBuf>,identity:&protocol::desk::ExistingWorkspace)->std::io::Result<()>{
    let path=pi_home_file("workspaces.json").ok_or_else(||std::io::Error::other("No home directory"))?;
    register_workspace_at_checked(&path,list,Path::new(&identity.path),Some(identity))
}
fn register_workspace_at(path:&Path,list:&mut Vec<PathBuf>,dir:&Path)->std::io::Result<()> {
    register_workspace_at_checked(path,list,dir,None)
}
fn register_workspace_at_checked(path:&Path,list:&mut Vec<PathBuf>,dir:&Path,identity:Option<&protocol::desk::ExistingWorkspace>)->std::io::Result<()> {
    use std::io::Write;
    let parent=path.parent().ok_or_else(||std::io::Error::other("Missing registry directory"))?;
    let home=parent.parent().ok_or_else(||std::io::Error::other("Missing home directory"))?;
    let _lease=protocol::lease::acquire_named(home,"workspace-registry.lock")?;
    let validate=||if identity.is_some_and(|expected|protocol::desk::existing_workspace_for_home(home,dir).as_ref()!=Ok(expected)){Err(std::io::Error::other("Existing project identity changed"))}else{Ok(())};
    validate()?;
    if path.symlink_metadata().is_ok_and(|m|!m.is_file()){return Err(std::io::Error::other("Workspace registry must be a regular file"));}
    let mut stored:Vec<String>=match std::fs::read_to_string(path){Ok(text)=>serde_json::from_str(&text).map_err(std::io::Error::other)?,Err(e) if e.kind()==std::io::ErrorKind::NotFound=>vec![],Err(e)=>return Err(e)};
    stored.retain(|p|PathBuf::from(p).canonicalize().ok().as_deref()!=Some(dir));
    stored.insert(0,dir.display().to_string());
    let temp=parent.join(format!(".workspaces-{}-{}.tmp",std::process::id(),protocol::evidence::timestamp()));
    let result=(||{let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;file.write_all(serde_json::to_string_pretty(&stored).map_err(std::io::Error::other)?.as_bytes())?;file.sync_all()?;validate()?;std::fs::rename(&temp,path)})();
    if result.is_err(){let _=std::fs::remove_file(&temp);return result;}
    list.retain(|p|p!=dir);list.insert(0,dir.to_owned());Ok(())
}

pub fn load_provider_presets() -> Vec<(String, String, String, Option<String>)> {
    let Some(path) = pi_home_file("presets.json") else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|v| {
            let name = v["name"].as_str()?.to_string();
            let base_url = v["base_url"].as_str().unwrap_or("").to_string();
            let model = v["model"].as_str().unwrap_or("").to_string();
            let api_key = v["api_key"].as_str().map(str::to_string);
            Some((name, base_url, model, api_key))
        })
        .collect()
}

pub fn save_provider_preset(name: &str, base_url: &str, model: &str, api_key: Option<&str>) {
    let Some(path) = pi_home_file("presets.json") else {
        return;
    };
    let mut presets = load_provider_presets();
    let existing_key = presets
        .iter()
        .find(|(n, u, _, _)| n == name && u.trim_end_matches('/') == base_url.trim_end_matches('/'))
        .and_then(|(_, _, _, k)| k.clone());
    presets.retain(|(n, _, _, _)| n != name);
    presets.insert(
        0,
        (
            name.to_string(),
            base_url.to_string(),
            model.to_string(),
            api_key.map(str::to_string).or(existing_key),
        ),
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let arr: Vec<Value> = presets
        .into_iter()
        .map(|(n, u, m, k)| {
            let mut obj = json!({ "name": n, "base_url": u, "model": m });
            if let Some(key) = k {
                obj["api_key"] = Value::String(key);
            }
            obj
        })
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&arr) {
        let _ = std::fs::write(&path, format!("{json}\n"));
    }
}

pub fn find_provider_preset(name: &str) -> Option<(String, String, Option<String>)> {
    load_provider_presets()
        .into_iter()
        .find(|(n, _, _, _)| n == name)
        .map(|(_, u, m, k)| (u, m, k))
}

/// One entry in a lazy directory listing for the Files tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// Instant 1-level directory listing inside `root` (never blocks on agent turns or walks 5000 files).
pub fn list_dir_entries(root: &Path, rel_dir: &str) -> Vec<DirEntryItem> {
    let trimmed = rel_dir.trim().trim_matches('/');
    if trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return Vec::new();
    }
    let target = if trimmed.is_empty() || trimmed == "." {
        root.to_path_buf()
    } else {
        root.join(trimmed)
    };
    let Ok(entries) = std::fs::read_dir(&target) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            || matches!(
                name.as_str(),
                "target" | "node_modules" | "Library" | "Applications" | "Movies" | "Music" | "Pictures"
            )
        {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let path = if trimmed.is_empty() || trimmed == "." {
            name.clone()
        } else {
            format!("{trimmed}/{name}")
        };
        let item = DirEntryItem { name, path, is_dir };
        if is_dir {
            dirs.push(item);
        } else {
            files.push(item);
        }
    }
    dirs.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());
    dirs.extend(files);
    dirs
}

/// Read one workspace-relative file directly for the Files viewer (capped at 256 KB).
pub fn read_workspace_file(root: &Path, rel: &str) -> Result<String, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return Err("invalid workspace-relative path".to_string());
    }
    let bytes = std::fs::read(root.join(trimmed)).map_err(|err| err.to_string())?;
    if bytes.len() > 256 * 1024 {
        let slice = String::from_utf8_lossy(&bytes[..256 * 1024]).into_owned();
        Ok(format!("{slice}\n\n… [truncated at 256 KB]"))
    } else {
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Read HEAD without launching a git subprocess for each streamed update.
pub fn branch(root: &Path) -> Option<String> {
    let mut git = root.ancestors().map(|p| p.join(".git")).find(|p| p.exists())?;
    if git.is_file() {
        let link = std::fs::read_to_string(&git).ok()?;
        git = git.parent()?.join(link.trim().strip_prefix("gitdir: ")?);
    }
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/")
        .map(str::to_string).unwrap_or_else(|| head.chars().take(8).collect()))
}

/// Build the quick-open list off the AppKit thread. Git applies project ignore rules.
pub fn quick_files(root: &Path) -> Vec<String> {
    if let Ok(result) = std::process::Command::new("git").current_dir(root)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ".", ":(exclude).pi"])
        .output()
    {
        if result.status.success() {
            return String::from_utf8_lossy(&result.stdout).split('\0')
                .filter(|p| !p.is_empty()).map(str::to_owned).collect();
        }
    }
    let mut dirs = vec![String::new()];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in list_dir_entries(root, &dir) {
            if entry.is_dir { dirs.push(entry.path); } else { files.push(entry.path); }
        }
    }
    files
}

/// A Finder launch without a selected project opens Desk, not the entire home as a repo.
pub fn prepare_initial_desk()->Result<PathBuf,String>{
    let recent=load_recent_workspaces();
    let source=recent.first().map(PathBuf::as_path);
    let settings:Value=source.and_then(|path|std::fs::read_to_string(path.join(".pi/settings.json")).ok())
        .and_then(|text|serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
    let director=settings["director_preset"].as_str().filter(|name|find_provider_preset(name).is_some()).unwrap_or("");
    prepare_desk(source,director,settings["base_url"].as_str().unwrap_or(""),settings["model"].as_str().unwrap_or(""))
}

/// Seed Desk once from the active workspace's Director (or Builder if unset).
/// No keys are exposed to the web view; the child resolves its own saved settings.
pub fn prepare_desk(source: Option<&Path>, director: &str, builder_url: &str, builder_model: &str) -> Result<PathBuf, String> {
    let root = protocol::desk::root().ok_or("No home directory for Desk")?;
    std::fs::create_dir_all(root.join(".pi")).map_err(|e| e.to_string())?;
    let path = root.join(".pi/settings.json");
    if !path.exists() {
        let mut settings = if director.is_empty() {
            let mut settings = json!({"base_url":builder_url,"model":builder_model});
            if let Some(source) = source {
                if let Ok(text) = std::fs::read_to_string(source.join(".pi/settings.json")) {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if let Some(key) = value.get("api_key") { settings["api_key"] = key.clone(); }
                    }
                }
            }
            settings
        } else {
            let (url, model, key) = find_provider_preset(director).ok_or("Director preset no longer exists")?;
            json!({"base_url":url,"model":model,"api_key":key})
        };
        settings["auto_commit"] = json!(false);
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
        file.write_all(serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| e.to_string())?;
    }
    root.canonicalize().map_err(|e| e.to_string())
}

/// Compact observed repository facts for discovery, with no model/tool calls.
pub fn repo_snapshot(root: &Path, milestone: Option<&str>) -> String {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(root).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut facts = vec!["Repository snapshot (observed by Rust):".to_string()];
    facts.push(format!("Branch: {}", branch(root).unwrap_or_else(|| "not a git worktree".into())));
    facts.push(match git(&["status", "--porcelain=v1", "--untracked-files=normal"]) {
        Some(text) if text.is_empty() => "Worktree: clean".into(),
        Some(text) => format!("Worktree: dirty ({} status entries)", text.lines().count()),
        None => "Worktree: unavailable".into(),
    });
    facts.push("Recent commits:".into());
    if let Some(log) = git(&["log", "-5", "--format=%s"]) {
        facts.extend(log.lines().map(|s| format!("- {s}")));
    } else { facts.push("- none available".into()); }
    facts.push(format!("Active milestone and exit criteria: {}", milestone.unwrap_or("none declared")));
    facts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_drafts_are_private_bounded_and_reloaded() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("composer-drafts-{}-{}", std::process::id(), protocol::evidence::timestamp()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("composer-drafts.json");
        assert!(load_composer_drafts_at(&path).is_empty());
        save_composer_drafts_at(&path, &json!([["thread-1", "A private draft"], ["thread-2", "Another draft"]])).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load_composer_drafts_at(&path), vec![("thread-1".into(), "A private draft".into()), ("thread-2".into(), "Another draft".into())]);
        assert!(save_composer_drafts_at(&path, &json!([["thread-1", "x".repeat(200_001)]])).is_err());
        assert_eq!(load_composer_drafts_at(&path).len(), 2);
        save_composer_drafts_at(&path, &json!([])).unwrap();
        assert!(load_composer_drafts_at(&path).is_empty());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn existing_registration_is_metadata_only_and_rejects_a_replaced_folder(){
        let home=std::env::temp_dir().join(format!("gui-existing-{}-{}",std::process::id(),protocol::evidence::timestamp()));
        std::fs::create_dir_all(home.join(".pi")).unwrap();
        std::fs::create_dir_all(home.join("Documents/BookBox")).unwrap();
        let home=home.canonicalize().unwrap();let project=home.join("Documents/BookBox");let path=home.join(".pi/workspaces.json");
        std::fs::write(project.join("sentinel.txt"),"exact original").unwrap();
        std::fs::write(&path,serde_json::to_string(&vec![home.join("offline").display().to_string()]).unwrap()).unwrap();
        let identity=protocol::desk::existing_workspace_for_home(&home,&project).unwrap();
        let mut list=vec![];
        register_workspace_at_checked(&path,&mut list,&project,Some(&identity)).unwrap();
        assert_eq!(std::fs::read_to_string(project.join("sentinel.txt")).unwrap(),"exact original");
        assert_eq!(std::fs::read_dir(&project).unwrap().count(),1);
        let saved=std::fs::read(&path).unwrap();
        std::fs::rename(&project,home.join("Documents/Retired")).unwrap();std::fs::create_dir(&project).unwrap();
        assert!(register_workspace_at_checked(&path,&mut list,&project,Some(&identity)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),saved);
        assert_eq!(std::fs::read_dir(&project).unwrap().count(),0);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn registry_merges_stale_writers_and_preserves_unavailable_entries() {
        let root=std::env::temp_dir().join(format!("gui-registry-{}-{}",std::process::id(),protocol::evidence::timestamp()));
        std::fs::create_dir_all(root.join(".pi")).unwrap();
        for name in ["first","second"]{std::fs::create_dir(root.join(name)).unwrap();}
        let root=root.canonicalize().unwrap();let path=root.join(".pi/workspaces.json");
        let missing=root.join("offline");std::fs::write(&path,serde_json::to_string(&vec![missing.display().to_string()]).unwrap()).unwrap();
        let mut first=vec![];let mut stale=vec![];
        register_workspace_at(&path,&mut first,&root.join("first")).unwrap();
        let lease=protocol::lease::acquire_named(&root,"workspace-registry.lock").unwrap();
        assert!(register_workspace_at(&path,&mut stale,&root.join("second")).is_err());
        drop(lease);
        register_workspace_at(&path,&mut stale,&root.join("second")).unwrap();
        register_workspace_at(&path,&mut first,&root.join("first")).unwrap();
        let entries:Vec<String>=serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(entries,vec![root.join("first").display().to_string(),root.join("second").display().to_string(),missing.display().to_string()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sidebar_layout_round_trips_and_clamps_invalid_widths() {
        let root = std::env::temp_dir().join(format!(
            "gui-sidebar-{}-{}",
            std::process::id(),
            protocol::evidence::timestamp()
        ));
        let path = root.join(".pi/sidebar.json");
        assert_eq!(load_sidebar_layout_at(&path), (DEFAULT_SIDEBAR_WIDTH, false));

        save_sidebar_layout_at(&path, 320, true).unwrap();
        assert_eq!(load_sidebar_layout_at(&path), (320, true));
        save_sidebar_layout_at(&path, 1, false).unwrap();
        assert_eq!(load_sidebar_layout_at(&path), (MIN_SIDEBAR_WIDTH, false));
        save_sidebar_layout_at(&path, MAX_SIDEBAR_WIDTH + 1, true).unwrap();
        assert_eq!(load_sidebar_layout_at(&path), (MAX_SIDEBAR_WIDTH, true));

        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_sidebar_layout_at(&path), (DEFAULT_SIDEBAR_WIDTH, false));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sidebar_layout_rejects_a_non_file_preference_path() {
        let root = std::env::temp_dir().join(format!(
            "gui-sidebar-directory-{}-{}",
            std::process::id(),
            protocol::evidence::timestamp()
        ));
        std::fs::create_dir_all(&root).unwrap();
        assert!(save_sidebar_layout_at(&root, 248, false).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_dir_entries_sorts_dirs_first_and_skips_hidden_and_target() {
        let root = std::env::temp_dir().join(format!("gui-persist-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(root.join("README.md"), "# hi\n").unwrap();

        let items = list_dir_entries(&root, "");
        let names: Vec<(&str, bool)> = items.iter().map(|i| (i.name.as_str(), i.is_dir)).collect();
        assert_eq!(names, vec![("src", true), ("Cargo.toml", false), ("README.md", false)]);
        assert!(read_workspace_file(&root, "../escape").is_err());
        assert_eq!(read_workspace_file(&root, "Cargo.toml").unwrap(), "[workspace]\n");

        let _ = std::fs::remove_dir_all(&root);
    }
}
