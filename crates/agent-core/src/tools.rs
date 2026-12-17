//! Workspace tools exposed to the model: `read`, `write`, `exec`, `propose_task`.
//!
//! Each tool is declared once as an OpenAI function spec and executed against
//! the agent process's workspace root (the directory the agent was started in).

use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

/// Largest tool output handed back to the model, in bytes.
const MAX_OUTPUT_BYTES: usize = 32 * 1024;

/// Tools bound to one workspace root.
pub struct ToolRegistry {
    root: PathBuf,
}

impl ToolRegistry {
    /// Bind the registry to the agent process's current directory.
    pub fn new() -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        ToolRegistry { root: normalize(&root) }
    }

    /// Workspace root every tool path is resolved against.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// OpenAI `tools` array for the chat-completions request.
    pub fn specs(&self) -> Vec<Value> {
        vec![
            json!({
                "type": "function",
                "function": {
                    "name": "read",
                    "description": format!(
                        "Read a UTF-8 text file from the workspace at {}. Paths are relative to the workspace root.",
                        self.root.display()
                    ),
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "File path to read." },
                        },
                        "required": ["path"],
                    },
                },
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "write",
                    "description": "Write a UTF-8 text file into the workspace, creating parent directories.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "File path to write." },
                            "content": { "type": "string", "description": "Full file contents." },
                        },
                        "required": ["path", "content"],
                    },
                },
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "exec",
                    "description": "Run a shell command in the workspace root and return its combined output.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "command": { "type": "string", "description": "Shell command to run." },
                        },
                        "required": ["command"],
                    },
                },
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "propose_task",
                    "description": "Propose a task to the operator. The window shows an Accept/Decline dialog; accepting runs the task in a fresh context.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "description": "Short task title." },
                            "description": { "type": "string", "description": "What the task should do." },
                        },
                        "required": ["title", "description"],
                    },
                },
            }),
        ]
    }

    /// Run one tool, returning either its output or a reason it could not run.
    ///
    /// Callers gate destructive tools first: see [`is_destructive`].
    pub fn execute(&self, name: &str, arguments: &Value) -> Result<String, String> {
        match name {
            "read" => {
                let path = required_str(arguments, "path")?;
                self.read(&path)
            }
            "write" => {
                let path = required_str(arguments, "path")?;
                let content = required_str(arguments, "content")?;
                self.write(&path, &content)
            }
            "exec" => {
                let command = required_str(arguments, "command")?;
                self.exec(&command)
            }
            "propose_task" => {
                let title = required_str(arguments, "title")?;
                // Validated here so a proposal without both fields fails as a tool error;
                // the turn loop reads the fields itself for the `Proposal` event.
                let _description = required_str(arguments, "description")?;
                // The turn loop turns this into a `Proposal` event for the GUI;
                // the model is simply told the proposal was delivered.
                Ok(format!("proposed {title:?} to the operator; awaiting their decision"))
            }
            other => Err(format!("unknown tool {other:?}")),
        }
    }

    fn read(&self, path: &str) -> Result<String, String> {
        let path = self.resolve(path)?;
        let contents = std::fs::read_to_string(&path)
            .map_err(|err| format!("read failed for {}: {err}", self.display(&path)))?;
        Ok(clamp(&contents))
    }

    fn write(&self, path: &str, content: &str) -> Result<String, String> {
        let path = self.resolve(path)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
            }
        }
        std::fs::write(&path, content)
            .map_err(|err| format!("write failed for {}: {err}", self.display(&path)))?;
        Ok(format!("wrote {} bytes to {}", content.len(), self.display(&path)))
    }

    fn exec(&self, command: &str) -> Result<String, String> {
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&self.root)
            .output()
            .map_err(|err| format!("exec failed: {err}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        let mut text = String::new();
        if !output.status.success() {
            text.push_str(&format!("command failed ({})\n", describe_status(&output.status)));
        }
        if stdout.trim().is_empty() && output.status.success() {
            text.push_str("(no output)");
        } else {
            text.push_str(stdout.trim_end());
        }
        if !stderr.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str("[stderr]\n");
            text.push_str(stderr.trim_end());
        }
        Ok(clamp(&text))
    }

    /// Resolve a model-supplied path inside the workspace, refusing escapes.
    fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        if raw.trim().is_empty() {
            return Err("path must not be empty".to_string());
        }
        let candidate = normalize(&self.root.join(raw));
        if candidate != self.root && !candidate.starts_with(&self.root) {
            return Err(format!("path escapes the workspace: {raw}"));
        }
        Ok(candidate)
    }

    fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|relative| relative.display().to_string())
            .unwrap_or_else(|_| path.display().to_string())
    }
}

/// Whether a tool changes the workspace or runs a command, and therefore waits for
/// the operator's approval before it runs. `read` only looks at the workspace, so
/// it is never gated.
pub fn is_destructive(name: &str) -> bool {
    matches!(name, "write" | "exec")
}

fn required_str(arguments: &Value, key: &str) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("tool argument {key:?} is missing or not a string"))
}

/// Lexically normalize away `.` and `..` components without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn describe_status(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit status {code}"),
        None => "terminated by a signal".to_string(),
    }
}

/// Cap output so one huge file cannot flood the NDJSON stream.
fn clamp(text: &str) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_OUTPUT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated at {} bytes]", &text[..end], MAX_OUTPUT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_declare_the_four_tools_as_openai_functions() {
        let registry = ToolRegistry::new();
        let specs = registry.specs();
        let names: Vec<&str> = specs
            .iter()
            .map(|spec| spec["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["read", "write", "exec", "propose_task"]);
        assert!(specs.iter().all(|spec| spec["type"] == json!("function")));
    }

    #[test]
    fn paths_escaping_the_workspace_are_refused() {
        let registry = ToolRegistry { root: PathBuf::from("/tmp/workspace") };
        assert!(registry.resolve("../outside.txt").is_err());
        assert_eq!(registry.resolve("notes.txt").unwrap(), PathBuf::from("/tmp/workspace/notes.txt"));
    }

    #[test]
    fn only_the_workspace_changing_tools_need_approval() {
        assert!(is_destructive("write"));
        assert!(is_destructive("exec"));
        assert!(!is_destructive("read"));
        assert!(!is_destructive(""));
    }
}
