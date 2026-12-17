//! One local checkpoint for the latest approved task in each thread.
//! Never deserialize an executable command or replay a tool call.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub title: String,
    pub description: String,
    pub stage: String,
}

fn path(root: &Path, id: &str) -> io::Result<PathBuf> {
    if id.is_empty() || id.contains('/') || id.contains("..") || id == "." {
        return Err(io::Error::other("Invalid thread"));
    }
    let dir = root.join(".pi/sessions").join(id);
    if !dir.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(io::Error::other("Invalid checkpoint directory"));
    }
    Ok(dir.join("pending.json"))
}

impl Pending {
    pub fn save(&self, root: &Path, id: &str) -> io::Result<()> {
        let dest = path(root, id)?;
        let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(&serde_json::to_vec(self)?)?;
            file.sync_all()?;
            fs::rename(&tmp, dest)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub fn load(root: &Path, id: &str) -> Option<Self> {
        let dest = path(root, id).ok()?;
        if !dest.symlink_metadata().ok()?.is_file() {
            return None;
        }
        serde_json::from_slice(&fs::read(dest).ok()?).ok()
    }

    pub fn clear(&self, root: &Path, id: &str) -> io::Result<()> {
        if Self::load(root, id).as_ref() != Some(self) {
            return Err(io::Error::other("Checkpoint changed"));
        }
        fs::remove_file(path(root, id)?)
    }

    pub fn inspection(&self) -> String {
        format!("Inspect this interrupted task read-only. Check current files first. Previous actions may already have succeeded. Do not repeat them. Propose only remaining work for explicit approval. Ask if uncertain.\nLast checkpoint: {}\nTask: {}\n{}",self.stage,self.title,self.description)
    }
}

#[test]
fn checkpoint_survives_restart_and_stale_clear_is_refused() {
    let root = std::env::temp_dir().join(format!("recovery-{}", std::process::id()));
    fs::create_dir_all(root.join(".pi/sessions/test")).unwrap();
    let mut task = Pending {
        title: "Example".into(),
        description: "Fix tests".into(),
        stage: "Starting".into(),
    };
    task.save(&root, "test").unwrap();
    let old = Pending::load(&root, "test").unwrap();
    task.stage = "Verifying".into();
    task.save(&root, "test").unwrap();
    assert!(old.clear(&root, "test").is_err());
    assert_eq!(Pending::load(&root, "test").unwrap(), task);
    assert!(task.save(&root, "../other").is_err());
    task.clear(&root, "test").unwrap();
    assert!(Pending::load(&root, "test").is_none());
    fs::remove_dir_all(root).unwrap();
}
