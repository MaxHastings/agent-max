//! Workspace tools exposed to the model: `read`, `write`, `exec`, `propose_task`.
//!
//! Each tool is declared once as an OpenAI function spec and executed against
//! the agent process's workspace root (the directory the agent was started in).
//!
//! A `write` over a file that already existed also reports that file's old-vs-new change as a
//! unified diff ([`ToolOutcome::diff`]), so the turn can show the operator what it altered. The
//! diff is the operator's review copy and never reaches the model.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};

use crate::http::CancelFlag;

/// Largest tool output handed back to the model, in bytes.
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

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

    pub fn is_desk(&self) -> bool { protocol::desk::is_desk(&self.root) }

    /// OpenAI `tools` array for the chat-completions request.
    #[allow(dead_code)]
    pub fn specs(&self) -> Vec<Value> {
        self.specs_for(false)
    }

    /// OpenAI `tools` array, optionally restricted to read-only inspection + `propose_task`.
    pub fn specs_for(&self, read_only: bool) -> Vec<Value> {
        if self.is_desk() { return protocol::desk::tool_specs(); }
        let mut specs = vec![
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
                    "name": "ls",
                    "description": "List files and directories inside a workspace-relative directory (read-only).",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Directory path relative to workspace root (default '.')." },
                        },
                    },
                },
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "grep",
                    "description": "Search for a text substring across workspace files (read-only, skips .git/target/node_modules).",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "pattern": { "type": "string", "description": "Text pattern to search for." },
                            "path": { "type": "string", "description": "Optional workspace-relative file or directory (default '.')." },
                            "ignore_case": { "type": "boolean", "description": "Case-insensitive search when true." },
                        },
                        "required": ["pattern"],
                    },
                },
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "find",
                    "description": "Find workspace-relative file paths whose name or path contains a substring (read-only).",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "pattern": { "type": "string", "description": "Substring to match against relative paths (empty lists all files)." },
                            "path": { "type": "string", "description": "Optional starting directory (default '.')." },
                        },
                    },
                },
            }),
        ];

        if !read_only {
            specs.push(json!({
                "type": "function",
                "function": {
                    "name": "edit",
                    "description": "Replace one exact text snippet in an existing workspace file. Fails if old_text is missing or matches more than once.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "File path to edit." },
                            "old_text": { "type": "string", "description": "Exact existing text to replace." },
                            "new_text": { "type": "string", "description": "Replacement text." },
                        },
                        "required": ["path", "old_text", "new_text"],
                    },
                },
            }));
            specs.push(json!({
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
            }));
            specs.push(json!({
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
            }));
            specs.push(json!({
                "type": "function",
                "function": {
                    "name": "update_plan",
                    "description": "Publish or update a short 3-5 step plain-English checklist so the operator sees live progress above the composer. Mark the current step in_progress and finished steps done.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "steps": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "title": { "type": "string", "description": "Short 2-6 word plain-English step." },
                                        "status": { "type": "string", "enum": ["pending", "in_progress", "done"] }
                                    },
                                    "required": ["title", "status"]
                                }
                            }
                        },
                        "required": ["steps"]
                    }
                }
            }));
        }

        specs.push(json!({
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
        }));
        specs
    }

    /// Run one tool, returning either what it produced or a reason it could not run.
    ///
    /// A `write` that replaced a file which already existed comes back with its old-vs-new
    /// change on [`ToolOutcome::diff`]; every other call carries only its output.
    ///
    /// Callers gate destructive tools first: see [`is_destructive`].
    #[allow(dead_code)]
    pub fn execute(&self, name: &str, arguments: &Value) -> Result<ToolOutcome, String> {
        let never_cancel = CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        self.execute_cancellable(name, arguments, &never_cancel)
    }

    /// Run one tool with cancellation awareness (used by the turn loop so `exec` stops promptly).
    pub fn execute_cancellable(
        &self,
        name: &str,
        arguments: &Value,
        cancel: &CancelFlag,
    ) -> Result<ToolOutcome, String> {
        if self.is_desk() { return Err("Desk tools are proposals only; no direct execution".into()); }
        match name {
            "ls" => {
                let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                self.ls(path).map(ToolOutcome::new)
            }
            "read" => {
                let path = required_str(arguments, "path")?;
                self.read(&path).map(ToolOutcome::new)
            }
            "grep" => {
                let pattern = required_str(arguments, "pattern")?;
                let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                let ignore_case = arguments.get("ignore_case").and_then(Value::as_bool).unwrap_or(false);
                self.grep(&pattern, path, ignore_case).map(ToolOutcome::new)
            }
            "find" => {
                let pattern = arguments.get("pattern").and_then(Value::as_str).unwrap_or("");
                let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                self.find(pattern, path).map(ToolOutcome::new)
            }
            "edit" => {
                let path = required_str(arguments, "path")?;
                let old_text = required_str(arguments, "old_text")?;
                let new_text = arguments
                    .get("new_text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tool argument \"new_text\" is missing or not a string".to_string())?;
                self.edit(&path, &old_text, new_text)
            }
            "write" => {
                let path = required_str(arguments, "path")?;
                let content = required_str(arguments, "content")?;
                self.write(&path, &content)
            }
            "exec" => {
                let command = required_str(arguments, "command")?;
                self.run_command(&command, cancel).map(|(_, output)| ToolOutcome::new(clamp(&output)))
            }
            "update_plan" => {
                let count = arguments
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                Ok(ToolOutcome::new(format!("plan updated ({count} steps)")))
            }
            "propose_task" => {
                let title = required_str(arguments, "title")?;
                let _description = required_str(arguments, "description")?;
                Ok(ToolOutcome::new(format!("proposed {title:?} to the operator; awaiting their decision")))
            }
            other => Err(format!("unknown tool {other:?}")),
        }
    }

    fn ls(&self, raw_path: &str) -> Result<String, String> {
        let dir = if raw_path.trim().is_empty() || raw_path.trim() == "." {
            self.root.clone()
        } else {
            self.resolve(raw_path)?
        };
        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .map_err(|err| format!("ls failed for {}: {err}", self.display(&dir)))?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if matches!(name.as_str(), ".git" | ".pi" | "target" | "node_modules") || name.starts_with(".env") {
                    return None;
                }
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                Some(if is_dir { format!("{name}/") } else { name })
            })
            .collect();
        entries.sort();
        if entries.is_empty() {
            Ok("(empty directory)".to_string())
        } else {
            Ok(clamp(&entries.join("\n")))
        }
    }

    fn read(&self, path: &str) -> Result<String, String> {
        let path = self.resolve(path)?;
        let contents = std::fs::read_to_string(&path)
            .map_err(|err| format!("read failed for {}: {err}", self.display(&path)))?;
        Ok(clamp(&contents))
    }

    fn grep(&self, pattern: &str, raw_path: &str, ignore_case: bool) -> Result<String, String> {
        let start = if raw_path.trim().is_empty() || raw_path.trim() == "." {
            self.root.clone()
        } else {
            self.resolve(raw_path)?
        };
        let needle = if ignore_case { pattern.to_ascii_lowercase() } else { pattern.to_string() };
        let mut files = Vec::new();
        collect_files(&start, &mut files, 10_000);
        let mut matches = Vec::new();
        for file in files {
            if matches.len() >= 500 {
                break;
            }
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let rel = self.display(&file);
            for (idx, line) in text.lines().enumerate() {
                let hay = if ignore_case { line.to_ascii_lowercase() } else { line.to_string() };
                if hay.contains(&needle) {
                    matches.push(format!("{rel}:{}: {}", idx + 1, line.trim_end()));
                    if matches.len() >= 500 {
                        break;
                    }
                }
            }
        }
        if matches.is_empty() {
            Ok("(no matches)".to_string())
        } else {
            Ok(clamp(&matches.join("\n")))
        }
    }

    fn find(&self, pattern: &str, raw_path: &str) -> Result<String, String> {
        let start = if raw_path.trim().is_empty() || raw_path.trim() == "." {
            self.root.clone()
        } else {
            self.resolve(raw_path)?
        };
        let mut files = Vec::new();
        collect_files(&start, &mut files, 10_000);
        let needle = pattern.to_ascii_lowercase();
        let mut out: Vec<String> = files
            .into_iter()
            .map(|p| self.display(&p))
            .filter(|rel| needle.is_empty() || rel.to_ascii_lowercase().contains(&needle))
            .take(500)
            .collect();
        out.sort();
        if out.is_empty() {
            Ok("(no matching files)".to_string())
        } else {
            Ok(clamp(&out.join("\n")))
        }
    }

    /// Direction is shared between Desk and the workspace worker. The caller pins
    /// the document it began with; all structured model edits use the same CAS.
    pub(crate) fn write_direction(&self,expected:&protocol::direction::Snapshot,name:&str,args:&Value)->Result<ToolOutcome,String>{
        let old=expected.authoritative.as_deref();
        let updated=if name=="edit"{let previous=old.ok_or("Direction did not exist at turn start")?;let old_text=required_str(args,"old_text")?;let new_text=args["new_text"].as_str().ok_or("Missing new_text")?;if previous.matches(&old_text).count()!=1{return Err("Direction edit must match exactly once".into());}previous.replacen(&old_text,new_text,1)}else{args["content"].as_str().ok_or("Missing content")?.to_owned()};
        protocol::direction::write_snapshot(&self.root,expected,&updated).map_err(|e|format!("Direction not changed: {e}. Re-read the current approved Direction before another turn."))?;
        Ok(ToolOutcome{output:if name=="edit"{"edited PROJECT_DIRECTION.md".into()}else{format!("wrote {} bytes to PROJECT_DIRECTION.md",updated.len())},diff:old.and_then(|previous|unified_diff("PROJECT_DIRECTION.md",previous,&updated))})
    }

    fn edit(&self, path: &str, old_text: &str, new_text: &str) -> Result<ToolOutcome, String> {
        let path = self.resolve(path)?;
        let relative = self.display(&path);
        let previous = std::fs::read_to_string(&path)
            .map_err(|err| format!("edit failed to read {relative}: {err}"))?;
        let count = previous.matches(old_text).count();
        if count == 0 {
            return Err(format!("old_text not found in {relative}"));
        }
        if count > 1 {
            return Err(format!("old_text matched {count} times in {relative}; include more context"));
        }
        let updated = previous.replacen(old_text, new_text, 1);
        std::fs::write(&path, &updated)
            .map_err(|err| format!("edit failed to write {relative}: {err}"))?;
        Ok(ToolOutcome {
            output: format!("edited {relative}"),
            diff: unified_diff(&relative, &previous, &updated),
        })
    }

    /// Write `content` over `path`, creating parent directories, and report the change it made:
    /// a file that already existed comes back with its old-vs-new unified diff for the
    /// operator's review, and one created fresh carries nothing to review.
    fn write(&self, path: &str, content: &str) -> Result<ToolOutcome, String> {
        let path = self.resolve(path)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
            }
        }

        // Whatever the file holds right now is the old side of the review copy, so it is
        // read before the overwrite. A missing or unreadable file has no old side: the write
        // still goes ahead, it just has no diff.
        let previous = std::fs::read_to_string(&path).ok();

        std::fs::write(&path, content)
            .map_err(|err| format!("write failed for {}: {err}", self.display(&path)))?;

        let relative = self.display(&path);
        Ok(ToolOutcome {
            output: format!("wrote {} bytes to {}", content.len(), relative),
            diff: previous.as_deref().and_then(|old| unified_diff(&relative, old, content)),
        })
    }

    pub fn run_command(&self, command: &str, cancel: &CancelFlag) -> Result<(bool, String), String> {
        if cancel.load(Ordering::SeqCst) {
            return Err("command cancelled".to_string());
        }

        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(command)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|err| format!("exec failed: {err}"))?;
        let pid = child.id();

        let mut stdout_pipe = child.stdout.take().expect("stdout was piped");
        let mut stderr_pipe = child.stderr.take().expect("stderr was piped");
        let out_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });
        let err_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            buf
        });

        let deadline = std::env::var("AGENT_EXEC_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(|ms| (Instant::now() + Duration::from_millis(ms), ms));

        let status = loop {
            if let Some(status) = child.try_wait().map_err(|err| format!("exec wait failed: {err}"))? {
                break status;
            }
            if cancel.load(Ordering::SeqCst) {
                kill_process_tree(pid, &mut child);
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err("command cancelled".to_string());
            }
            if let Some((limit_at, timeout_ms)) = deadline {
                if Instant::now() >= limit_at {
                    kill_process_tree(pid, &mut child);
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err(format!("command timed out after {}s", timeout_ms.div_ceil(1000)));
                }
            }
            thread::sleep(Duration::from_millis(20));
        };

        let out_bytes = out_reader.join().unwrap_or_default();
        let err_bytes = err_reader.join().unwrap_or_default();
        let stdout = String::from_utf8_lossy(&out_bytes).into_owned();
        let stderr = String::from_utf8_lossy(&err_bytes).into_owned();

        let mut text = String::new();
        if !status.success() {
            text.push_str(&format!("command failed ({})\n", describe_status(&status)));
        }
        if stdout.trim().is_empty() && status.success() {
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
        Ok((status.success(), text))
    }

    /// Resolve a model-supplied path inside the workspace, refusing escapes.
    pub(crate) fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        if raw.trim().is_empty() {
            return Err("path must not be empty".to_string());
        }
        let candidate = normalize(&self.root.join(raw));
        if candidate != self.root && !candidate.starts_with(&self.root) {
            return Err(format!("path escapes the workspace: {raw}"));
        }
        let mut cursor=self.root.clone();
        if let Ok(relative)=candidate.strip_prefix(&self.root){
            for component in relative.components(){
                let name=component.as_os_str().to_string_lossy();
                if matches!(name.as_ref(),".git"|".pi") || name.starts_with(".env") {return Err("Private workspace metadata is not a model tool target.".into());}
                cursor.push(component);
                if cursor.symlink_metadata().is_ok_and(|m|m.file_type().is_symlink()){return Err("Symbolic links are not model tool targets.".into());}
                #[cfg(unix)] {use std::os::unix::fs::MetadataExt; if cursor.symlink_metadata().is_ok_and(|m|m.is_file()&&m.nlink()!=1){return Err("Hard links are not model tool targets.".into());}}
            }
        }
        Ok(candidate)
    }

    pub(crate) fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|relative| relative.display().to_string())
            .unwrap_or_else(|_| path.display().to_string())
    }
}

/// What one tool call produced.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    /// The output handed back to the model — the only part of a call it ever sees.
    pub output: String,
    /// The old-vs-new change of a file this call replaced, when there is one to review.
    pub diff: Option<FileChange>,
}

impl ToolOutcome {
    /// An outcome with nothing to review: only the output the model is told about.
    pub fn new(output: String) -> Self {
        ToolOutcome { output, diff: None }
    }
}

/// One file's old-vs-new change, as the window's diff review renders it.
#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    /// The written file's path relative to the workspace root.
    pub path: String,
    /// The change as a unified diff, hunks in file order.
    pub diff: String,
}

/// Whether a tool changes the workspace or runs a command, and therefore waits for
/// the operator's approval before it runs. `read` only looks at the workspace, so
/// it is never gated.
pub fn is_destructive(name: &str) -> bool {
    matches!(name, "write" | "edit" | "exec")
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if dir.is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for path in children {
        if out.len() >= limit {
            break;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if matches!(name, ".git" | ".pi" | "target" | "node_modules") || name.starts_with(".env") {
                continue;
            }
        }
        if path.symlink_metadata().is_ok_and(|m|m.file_type().is_symlink()){continue;}
        if path.is_dir() {
            collect_files(&path, out, limit);
        } else if path.is_file() {
            out.push(path);
        }
    }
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

/// One file's old-vs-new change as a unified diff: three lines of context, labelled with the
/// workspace-relative path so the window can name the file it is reviewing. `None` when the two
/// sides match, so the review pane is never shown an empty change.
fn unified_diff(path: &str, old: &str, content: &str) -> Option<FileChange> {
    let diff = TextDiff::from_lines(old, content);
    if !diff.iter_all_changes().any(|change| change.tag() != ChangeTag::Equal) {
        return None;
    }

    let text = format!("{}", diff.unified_diff().header(&format!("a/{path}"), &format!("b/{path}")));

    Some(FileChange { path: path.to_string(), diff: clamp(&text) })
}

/// Kill the spawned shell and its entire process group so background children do not linger.
fn kill_process_tree(pid: u32, child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .arg("-KILL")
            .arg(format!("-{pid}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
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
        assert_eq!(names, ["read", "ls", "grep", "find", "edit", "write", "exec", "update_plan", "propose_task"]);
        let ro_specs = registry.specs_for(true);
        let ro_names: Vec<&str> = ro_specs
            .iter()
            .map(|spec| spec["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(ro_names, ["read", "ls", "grep", "find", "propose_task"]);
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
    #[test]
    fn a_write_over_an_existing_file_reports_its_old_vs_new_diff() {
        let scratch = Scratch::new("write-diff");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        std::fs::write(scratch.path().join("notes.txt"), "one\ntwo\nthree\n").expect("failed to seed the file");

        let outcome = registry
            .execute("write", &json!({ "path": "notes.txt", "content": "one\nCHANGED\nthree\n" }))
            .expect("the write should run");

        // The model is told what it wrote, exactly as before.
        assert_eq!(outcome.output, "wrote 18 bytes to notes.txt");

        let change = outcome.diff.expect("a write over an existing file should carry a review diff");
        assert_eq!(change.path, "notes.txt");
        assert!(change.diff.contains("--- a/notes.txt"), "the diff should name the old side: {}", change.diff);
        assert!(change.diff.contains("+++ b/notes.txt"), "the diff should name the new side: {}", change.diff);
        assert!(change.diff.contains("-two"), "the diff should carry the removed line: {}", change.diff);
        assert!(change.diff.contains("+CHANGED"), "the diff should carry the added line: {}", change.diff);
        assert_eq!(std::fs::read_to_string(scratch.path().join("notes.txt")).unwrap(), "one\nCHANGED\nthree\n");
    }

    #[test]
    fn a_write_creating_a_new_file_carries_nothing_to_review() {
        let scratch = Scratch::new("fresh-write");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };

        let outcome = registry
            .execute("write", &json!({ "path": "fresh.txt", "content": "hello" }))
            .expect("the write should run");

        assert_eq!(outcome.output, "wrote 5 bytes to fresh.txt");
        assert!(outcome.diff.is_none(), "a new file has no old side to diff against: {:?}", outcome.diff);
    }

    #[test]
    fn a_write_that_leaves_a_file_unchanged_carries_no_diff() {
        let scratch = Scratch::new("same-write");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        std::fs::write(scratch.path().join("notes.txt"), "one\ntwo\n").expect("failed to seed the file");

        let outcome = registry
            .execute("write", &json!({ "path": "notes.txt", "content": "one\ntwo\n" }))
            .expect("the write should run");

        assert_eq!(outcome.output, "wrote 8 bytes to notes.txt");
        assert!(outcome.diff.is_none(), "an unchanged file has no change to review: {:?}", outcome.diff);
    }

    #[test]
    fn exec_stops_promptly_when_cancelled() {
        let scratch = Scratch::new("cancel-exec");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        let cancel = CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_clone = CancelFlag::clone(&cancel);
        let killer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            cancel_clone.store(true, Ordering::SeqCst);
        });

        let started = Instant::now();
        let err = registry
            .execute_cancellable("exec", &json!({ "command": "sleep 30" }), &cancel)
            .expect_err("cancelled exec must fail");
        let _ = killer.join();

        assert!(err.contains("cancelled"), "unexpected error: {err}");
        assert!(started.elapsed() < Duration::from_secs(2), "cancel took {:?}", started.elapsed());
    }

    #[test]
    fn edit_grep_find_ls_and_update_plan_work_cleanly() {
        let scratch = Scratch::new("new-tools");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        std::fs::create_dir_all(scratch.path().join("src")).unwrap();
        std::fs::write(scratch.path().join("src/lib.rs"), "pub fn alpha() {}\npub fn beta() {}\n").unwrap();

        let ls_out = registry.execute("ls", &json!({ "path": "." })).unwrap();
        assert!(ls_out.output.contains("src/"));

        let find_out = registry.execute("find", &json!({ "pattern": "lib.rs" })).unwrap();
        assert!(find_out.output.contains("src/lib.rs"));

        let grep_out = registry.execute("grep", &json!({ "pattern": "beta" })).unwrap();
        assert!(grep_out.output.contains("src/lib.rs:2:"));

        let edit_out = registry
            .execute("edit", &json!({ "path": "src/lib.rs", "old_text": "beta", "new_text": "gamma" }))
            .unwrap();
        assert!(edit_out.output.starts_with("edited "));
        assert!(edit_out.diff.is_some());
        assert!(std::fs::read_to_string(scratch.path().join("src/lib.rs")).unwrap().contains("gamma"));

        let plan_out = registry
            .execute("update_plan", &json!({ "steps": [{"title": "Build", "status": "in_progress"}] }))
            .unwrap();
        assert!(plan_out.output.contains("1 steps"));
    }

    /// A scratch workspace root under the temp dir, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!("agent-core-tools-{}-{}", std::process::id(), label));
            std::fs::create_dir_all(&root).expect("failed to create the scratch root");
            Scratch(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
