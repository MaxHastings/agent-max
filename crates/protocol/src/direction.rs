//! The single project-direction document shared by the window and agent.
//!
//! `PROJECT_DIRECTION.md` is always the write target. When it is absent, the
//! historical `.pi/direction.md` can be read so older workspaces keep their
//! direction; that fallback never becomes a second writable source of truth.

use std::path::{Path, PathBuf};

pub const AUTHORITATIVE_FILE: &str = "PROJECT_DIRECTION.md";
pub const LEGACY_FILE: &str = ".pi/direction.md";

/// The document resolved for reads, and whether it is the authoritative file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionDocument {
    pub path: PathBuf,
    pub text: String,
    pub authoritative: bool,
}

/// Resolve the direction document under `root` without treating a blank or
/// unreadable authoritative file as permission to use the legacy fallback.
/// The document text is preserved byte-for-byte for the editor; consumers that
/// want a trimmed prompt can trim it themselves.
pub fn read(root: &Path) -> Option<DirectionDocument> {
    let authoritative = root.join(AUTHORITATIVE_FILE);
    match std::fs::symlink_metadata(&authoritative) {
        Ok(_) => read_at(authoritative, true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            read_at(root.join(LEGACY_FILE), false)
        }
        Err(_) => None,
    }
}

fn read_at(path: PathBuf, authoritative: bool) -> Option<DirectionDocument> {
    let text = std::fs::read_to_string(&path).ok()?;
    (!text.trim().is_empty()).then_some(DirectionDocument {
        path,
        text,
        authoritative,
    })
}

/// Persist the complete direction document to the authoritative path only.
pub fn write(root: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(root.join(AUTHORITATIVE_FILE), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "protocol-direction-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join(".pi")).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn authoritative_document_wins_and_is_the_only_write_target() {
        let scratch = Scratch::new("authoritative");
        std::fs::write(scratch.0.join(LEGACY_FILE), "legacy direction").unwrap();
        std::fs::write(scratch.0.join(AUTHORITATIVE_FILE), " authoritative direction \n").unwrap();

        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, " authoritative direction \n");
        assert_eq!(document.path, scratch.0.join(AUTHORITATIVE_FILE));
        assert!(document.authoritative);

        write(&scratch.0, "edited roadmap").unwrap();
        assert_eq!(std::fs::read_to_string(scratch.0.join(AUTHORITATIVE_FILE)).unwrap(), "edited roadmap");
        assert_eq!(std::fs::read_to_string(scratch.0.join(LEGACY_FILE)).unwrap(), "legacy direction");
    }

    #[test]
    fn legacy_document_is_read_only_fallback_only_when_absent() {
        let scratch = Scratch::new("fallback");
        std::fs::write(scratch.0.join(LEGACY_FILE), " legacy direction \n").unwrap();

        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, " legacy direction \n");
        assert_eq!(document.path, scratch.0.join(LEGACY_FILE));
        assert!(!document.authoritative);

        write(&scratch.0, "new authoritative direction").unwrap();
        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, "new authoritative direction");
        assert!(document.authoritative);
        assert_eq!(std::fs::read_to_string(scratch.0.join(LEGACY_FILE)).unwrap(), " legacy direction \n");
    }

    #[test]
    fn blank_authoritative_file_does_not_resurrect_legacy_direction() {
        let scratch = Scratch::new("blank");
        std::fs::write(scratch.0.join(LEGACY_FILE), "legacy direction").unwrap();
        std::fs::write(scratch.0.join(AUTHORITATIVE_FILE), " \n").unwrap();

        assert!(read(&scratch.0).is_none());
    }
}
