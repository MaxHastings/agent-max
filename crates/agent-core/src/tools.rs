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

#[cfg(target_os="macos")]
enum ConfinedInvocation<'a>{
    Shell(&'a str),
    Argv{program:&'a str,args:&'a [std::ffi::OsString],cwd:&'a Path},
}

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
                        "Read UTF-8 source. Use start_line/end_line (1-based inclusive) for a focused implementation or reference; omit them for the whole file. Workspace root: {}.",
                        self.root.display()
                    ),
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "File path to read." },
                            "start_line": { "type": "integer", "description": "Optional first line, inclusive, starting at 1." },
                            "end_line": { "type": "integer", "description": "Optional last line, inclusive; defaults to 120 lines from start, at most 400 lines returned." },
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
                    "description": "Search workspace source by text or whole identifier (lexical, not semantic). Returns file:line; request context_lines to see definitions and references without reading whole files.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "pattern": { "type": "string", "description": "Text pattern to search for." },
                            "path": { "type": "string", "description": "Optional workspace-relative file or directory (default '.')." },
                            "ignore_case": { "type": "boolean", "description": "Case-insensitive search when true." },
                            "symbol": { "type": "boolean", "description": "Match whole identifier boundaries instead of substrings. Comments and strings are still lexical hits." },
                            "context_lines": { "type": "integer", "description": "Surrounding lines on either side of each match, 0–20." },
                            "max_matches": { "type": "integer", "description": "Maximum matching lines, 1–500 (default 60 for contextual/symbol search; otherwise 500)." },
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
                self.read(&path, arguments).map(ToolOutcome::new)
            }
            "grep" => {
                let pattern = required_str(arguments, "pattern")?;
                let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                self.grep(&pattern, path, arguments, cancel).map(ToolOutcome::new)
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

    fn read(&self, path: &str, args: &Value) -> Result<String, String> {
        let path = self.resolve(path)?;
        let contents = std::fs::read_to_string(&path)
            .map_err(|err| format!("read failed for {}: {err}", self.display(&path)))?;
        if args.get("start_line").is_none() && args.get("end_line").is_none() {
            return Ok(clamp(&contents));
        }
        let start = positive_arg(args, "start_line")?.unwrap_or(1);
        let requested_end = positive_arg(args, "end_line")?.unwrap_or(start.saturating_add(119));
        if requested_end < start { return Err("end_line precedes start_line".into()); }
        let total = contents.split_inclusive('\n').count();
        if start > total { return Err(format!("{} has only {total} lines", self.display(&path))); }
        let end = requested_end.min(start.saturating_add(399)).min(total);
        let body = contents.split_inclusive('\n').skip(start - 1).take(end - start + 1).collect::<String>();
        // The source remains verbatim, including newlines, so an exact edit can
        // reuse it. The header is evidence, not part of the editable source.
        let remaining = if end < requested_end && end < total { "; requested range limited to 400 lines" } else { "" };
        let display = self.display(&path);
        let mut header = format!("{display}:{start}-{end} of {total} lines{remaining} (verbatim source follows):\n");
        if header.len().saturating_add(body.len()) > MAX_OUTPUT_BYTES {
            header = format!("{display}: requested lines {start}-{end} of {total} (byte-limited excerpt follows, not the complete range):\n");
        }
        Ok(clamp(&format!("{header}{body}")))
    }

    fn grep(&self, pattern: &str, raw_path: &str, args: &Value, cancel: &CancelFlag) -> Result<String, String> {
        let start = if raw_path.trim().is_empty() || raw_path.trim() == "." {
            self.root.clone()
        } else {
            self.resolve(raw_path)?
        };
        let ignore_case = args["ignore_case"].as_bool().unwrap_or(false);
        let symbol = args["symbol"].as_bool().unwrap_or(false);
        let context = match args.get("context_lines") {
            Some(v) => v.as_u64().filter(|n| *n <= 20).ok_or("context_lines must be an integer from 0 to 20")? as usize,
            None => 0,
        };
        let limit = positive_arg(args, "max_matches")?.unwrap_or(if symbol || context > 0 { 60 } else { 500 });
        if limit > 500 { return Err("max_matches must not exceed 500".into()); }
        if symbol && !pattern.chars().all(identifier_char) { return Err("symbol search requires one identifier".into()); }
        let needle = if ignore_case { pattern.to_ascii_lowercase() } else { pattern.to_string() };
        let mut files = Vec::new();
        collect_files(&start, &mut files, 10_000);
        let scan_limited = files.len() == 10_000;
        let mut output = Vec::new();
        let mut matched = 0;
        let mut bytes = 0usize;
        let mut limited = false;
        'files: for file in files {
            if cancel.load(Ordering::SeqCst) { return Err("Search cancelled".into()); }
            // Keep the same root/path boundaries for a recursive search as explicit reads.
            let rel = self.display(&file);
            let Ok(resolved) = self.resolve(&rel) else { continue; };
            let Ok(text) = std::fs::read_to_string(&resolved) else { continue; };
            let lines: Vec<_> = text.lines().collect();
            let mut selected = std::collections::BTreeMap::new();
            for (idx, line) in lines.iter().enumerate() {
                let hay = if ignore_case { std::borrow::Cow::Owned(line.to_ascii_lowercase()) } else { std::borrow::Cow::Borrowed(*line) };
                if !lexical_match(&hay, &needle, symbol) { continue; }
                if matched >= limit { limited = true; break; }
                matched += 1;
                for n in idx.saturating_sub(context)..=idx.saturating_add(context).min(lines.len() - 1) {
                    selected.entry(n).or_insert(false);
                }
                selected.insert(idx, true);
            }
            for (idx, is_match) in selected {
                let line = if is_match { format!("{rel}:{}: {}", idx + 1, lines[idx].trim_end()) }
                    else { format!("{rel}-{}- {}", idx + 1, lines[idx].trim_end()) };
                if bytes.saturating_add(line.len() + 1) > MAX_OUTPUT_BYTES - 100 { limited = true; break 'files; }
                bytes += line.len() + 1;
                output.push(line);
            }
            if limited { break; }
        }
        if limited || scan_limited {
            output.push("[Search output limited; narrow the path or pattern for more results.]".into());
        }
        if output.is_empty() { Ok("(no matches)".to_string()) } else { Ok(output.join("\n")) }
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
        let original_verify=old.or(expected.legacy.as_deref()).and_then(protocol::task_scope::verify_spec);
        if original_verify!=protocol::task_scope::verify_spec(&updated){return Err("Model edits may not establish or change verification authority. The host or human owns that decision.".into());}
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

        self.run_process(cmd,cancel,false)
    }

    /// Run a task shell command in a disposable filesystem copy. The macOS
    /// kernel restricts external writes and network; no original HOME/env.
    #[cfg(target_os="macos")]
    pub(crate) fn isolated_command(original:&Path,stage:&Path,scratch:&Path,command:&str,cancel:&CancelFlag,persistent:&Path)->Result<(bool,String),String>{
        Self::confined_process(original,stage,scratch,ConfinedInvocation::Shell(command),cancel,None,Some(persistent))
    }
    /// Model-proposed checks have an immutable source copy. Only explicitly
    /// declared scratch roots and the private home can receive writes.
    #[cfg(target_os="macos")]
    pub(crate) fn sandboxed_verify(original:&Path,stage:&Path,scratch:&Path,command:&str,cancel:&CancelFlag,outputs:&[(PathBuf,bool)])->Result<(bool,String),String>{
        Self::confined_process(original,stage,scratch,ConfinedInvocation::Shell(command),cancel,Some(outputs),None)
    }
    #[cfg(target_os="macos")]
    pub(crate) fn sandboxed_plan_step(original:&Path,stage:&Path,scratch:&Path,cwd:&Path,program:&str,args:&[std::ffi::OsString],cancel:&CancelFlag)->Result<(bool,String),String>{
        Self::confined_process(original,stage,scratch,ConfinedInvocation::Argv{program,args,cwd},cancel,Some(&[]),None)
    }
    #[cfg(target_os="macos")]
    fn confined_process(original:&Path,stage:&Path,scratch:&Path,invocation:ConfinedInvocation<'_>,cancel:&CancelFlag,outputs:Option<&[(PathBuf,bool)]>,persistent:Option<&Path>)->Result<(bool,String),String>{
        let home=std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME unavailable")?;
        let tool_home=if home.join(".cargo/bin/cargo").is_file(){home.clone()}else{
            std::env::var_os("PATH").and_then(|v|std::env::split_paths(&v).find_map(|p|if p.ends_with(".cargo/bin")&&p.join("cargo").is_file(){p.parent()?.parent().map(Path::to_path_buf)}else{None})).unwrap_or_else(||home.clone())
        };
        let scratch=scratch.canonicalize().map_err(|e|e.to_string())?;
        let stage=stage.canonicalize().map_err(|e|e.to_string())?;
        let task_scratch=persistent.map(Path::canonicalize).transpose().map_err(|e|e.to_string())?.unwrap_or_else(||scratch.clone());
        let private_home=task_scratch.join("home");
        let cargo_home=private_home.join(".cargo");
        let cargo_target=task_scratch.join("target");
        for directory in [&private_home,&cargo_home,&cargo_target] {
            std::fs::create_dir_all(directory).map_err(|e|e.to_string())?;
            if directory.canonicalize().ok().as_ref()!=Some(directory) || !directory.symlink_metadata().is_ok_and(|m|m.is_dir()) {
                return Err("Unsafe alias in private build directory; start a fresh task.".into());
            }
        }
        // Seed only the public crates.io cache from the installed toolchain.
        // Never copy ~/.cargo/config.toml, credentials, Git or private registries.
        // On APFS, cp -c clones the cached files without allocating their bytes
        // again. The command cannot write to the operator's original cache.
        if stage.join("Cargo.toml").is_file() || matches!(&invocation,ConfinedInvocation::Shell(command) if command.contains("cargo")) {
            Self::seed_public_cargo_cache(&tool_home,&cargo_home)?;
        }
        let fetch_only=outputs.is_none() && matches!(&invocation,ConfinedInvocation::Shell(command) if command.trim()=="cargo fetch");
        if fetch_only {
            if !stage.join("Cargo.toml").is_file(){return Err("cargo fetch requires an existing project Cargo.toml".into());}
            // Cargo fetch executes no project build scripts. The fixed command
            // runs from private HOME, not from a project-provided config.
            // Refuse every Cargo configuration in its search ancestry rather
            // than letting a previous command install a credential helper.
            for ancestor in private_home.ancestors(){
                for name in [".cargo/config",".cargo/config.toml"]{
                    if ancestor.join(name).symlink_metadata().is_ok(){return Err("Dependency fetch would use a Cargo configuration outside the clean default; remove the task-local config or use an explicitly approved trusted check.".into());}
                }
            }
        }
        let quote=|p:&Path|serde_json::to_string(&p.to_string_lossy()).unwrap_or_default();
        let writable=match outputs{
            None=>format!("(subpath {}) (subpath {})",quote(&scratch),quote(&task_scratch)),
            Some(paths)=>std::iter::once(format!("(subpath {}) (subpath {})",quote(&private_home),quote(&cargo_target))).chain(paths.iter().map(|(p,directory)|format!("({} {})",if *directory{"subpath"}else{"literal"},quote(p)))).collect::<Vec<_>>().join(" "),
        };
        let network_policy=if fetch_only{""}else{"(deny network*)(deny mach-lookup)"};
        let profile=format!("(version 1)(allow default){network_policy}(deny appleevent-send)(deny signal)(deny file-write*)(deny file-read-data (subpath \"/Users\") (subpath \"/Volumes\") (subpath \"/private/tmp\") (subpath \"/private/var/folders\") (subpath {}) (subpath {}))(allow file-read-data (literal \"/private/tmp\") (literal \"/Users\") (literal {}) (literal {}) (literal {}) (subpath {}) (subpath {}) (subpath {}) (subpath {}))(allow file-write* {} (literal \"/dev/null\"))",quote(original),quote(&home),quote(&home),quote(&tool_home),quote(&tool_home.join(".cargo")),quote(&scratch),quote(&tool_home.join(".rustup")),quote(&tool_home.join(".cargo/bin")),quote(&task_scratch),writable);
        let path=format!("{}:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",tool_home.join(".cargo/bin").display());
        let mut cmd=Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p").arg(profile);
        match &invocation{
            ConfinedInvocation::Shell(_) if fetch_only=>{
                let cargo=tool_home.join(".cargo/bin/cargo");
                if !cargo.is_file(){return Err("Cargo executable not installed".into());}
                cmd.arg(cargo).args(["fetch","--manifest-path"]).arg(stage.join("Cargo.toml")).current_dir(&private_home);
            }
            ConfinedInvocation::Shell(command)=>{cmd.arg("/bin/bash").arg("-o").arg("pipefail").arg("-c").arg(command).current_dir(&stage);}
            ConfinedInvocation::Argv{program,args,cwd}=>{
                // The stage path is supplied as data by Rust. No shell is
                // inserted and no textual interpolation of arguments occurs.
                let cwd=cwd.canonicalize().map_err(|e|e.to_string())?;
                if cwd!=private_home.join("check"){return Err("Invalid private check working directory".into());}
                let executable=if let Some(relative)=program.strip_prefix("./"){
                    let file=cwd.join(relative);
                    if file.canonicalize().ok().as_ref()!=Some(&file)||!file.symlink_metadata().is_ok_and(|m|m.is_file()){return Err("Plan executable is not an exact private scratch file".into());}
                    file
                }else{
                    std::env::split_paths(&path).map(|dir|dir.join(*program)).find(|file|file.is_file()).ok_or_else(||format!("Installed check program not found: {program}"))?
                };
                cmd.arg(executable).args(*args).current_dir(cwd);
            }
        }
        cmd.env_clear().env("HOME",&private_home).env("TMPDIR",&private_home).env("CARGO_HOME",&cargo_home).env("CARGO_TARGET_DIR",&cargo_target).env("CARGO_NET_OFFLINE",if fetch_only{"false"}else{"true"}).env("AGENT_MAX_TASK_SCRATCH",&task_scratch)
            .env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CONFIG_GLOBAL","/dev/null").env("GIT_TERMINAL_PROMPT","0")
            .env("CARGO_NET_GIT_FETCH_WITH_CLI","false")
            .env("RUSTUP_HOME",tool_home.join(".rustup")).env("PATH",path)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // env_clear above intentionally drops every inherited variable;
        // native stage identity is added only for typed argv plans.
        if matches!(invocation,ConfinedInvocation::Argv{..}){cmd.env("AGENT_MAX_SOURCE_ROOT",&stage);}
        let registry=Self{root:stage};registry.run_process(cmd,cancel,true)
    }
    #[cfg(target_os="macos")]
    fn seed_public_cargo_cache(tool_home:&Path,cargo_home:&Path)->Result<(),String>{
        let ready=cargo_home.join(".agent-max-public-cache-ready");
        if ready.symlink_metadata().is_ok_and(|m|m.is_file()){return Ok(());}
        if ready.symlink_metadata().is_ok(){return Err("Unsafe alias in Cargo cache marker".into());}
        let registry=tool_home.join(".cargo/registry");
        let private_registry=cargo_home.join("registry");
        std::fs::create_dir_all(&private_registry).map_err(|e|e.to_string())?;
        if private_registry.canonicalize().ok().as_ref()!=Some(&private_registry){return Err("Unsafe alias in private Cargo registry".into());}
        for kind in ["index","cache"]{
            let source=registry.join(kind);
            let destination=cargo_home.join("registry").join(kind);
            std::fs::create_dir_all(&destination).map_err(|e|e.to_string())?;
            if destination.canonicalize().ok().as_ref()!=Some(&destination){return Err("Unsafe alias in private Cargo cache".into());}
            let entries=match std::fs::read_dir(&source){Ok(entries)=>entries,Err(e) if e.kind()==std::io::ErrorKind::NotFound=>continue,Err(e)=>return Err(e.to_string())};
            for entry in entries{
                let entry=entry.map_err(|e|e.to_string())?;
                if !entry.file_name().to_string_lossy().starts_with("index.crates.io-") || !entry.file_type().map_err(|e|e.to_string())?.is_dir(){continue;}
                let target=destination.join(entry.file_name());
                if target.exists(){continue;}
                let result=Command::new("/bin/cp").args(["-cR"]).arg(entry.path()).arg(&target).output().map_err(|e|e.to_string())?;
                if !result.status.success(){return Err(format!("Could not seed public Cargo cache: {}",String::from_utf8_lossy(&result.stderr)));}
            }
        }
        std::fs::write(ready,b"public cache only\n").map_err(|e|e.to_string())
    }
    #[cfg(not(target_os="macos"))]
    pub(crate) fn isolated_command(_original:&Path,_stage:&Path,_scratch:&Path,_command:&str,_cancel:&CancelFlag,_persistent:&Path)->Result<(bool,String),String>{Err("Isolated task shell is not supported on this platform; use typed file edits.".into())}

    #[cfg(not(target_os="macos"))]
    pub(crate) fn sandboxed_verify(_original:&Path,_stage:&Path,_scratch:&Path,_command:&str,_cancel:&CancelFlag,_outputs:&[(PathBuf,bool)])->Result<(bool,String),String>{Err("Sandboxed source verification is not supported on this platform".into())}

    #[cfg(not(target_os="macos"))]
    pub(crate) fn sandboxed_plan_step(_original:&Path,_stage:&Path,_scratch:&Path,_cwd:&Path,_program:&str,_args:&[std::ffi::OsString],_cancel:&CancelFlag)->Result<(bool,String),String>{Err("Sandboxed source verification is not supported on this platform".into())}

    /// The already user-trusted saved check keeps its normal account and
    /// installed dependencies, but cannot access the real project bytes. It
    /// runs against the copied source inputs, never against the live tree.
    #[cfg(target_os="macos")]
    pub(crate) fn isolated_verify(original:&Path,stage:&Path,command:&str,cancel:&CancelFlag)->Result<(bool,String),String>{
        let original=original.canonicalize().map_err(|e|e.to_string())?;
        let stage=stage.canonicalize().map_err(|e|e.to_string())?;
        let quote=serde_json::to_string(&original.to_string_lossy()).map_err(|e|e.to_string())?;
        let profile=format!("(version 1)(allow default)(deny file-write* (subpath {quote}))(deny file-read-data (subpath {quote}))");
        let mut cmd=Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p").arg(profile).arg("/bin/sh").arg("-c").arg(command).current_dir(&stage)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Git environment pointers would otherwise let the copied check operate
        // on a different repository rather than the disposable one.
        for(key,_)in std::env::vars_os(){if key.to_string_lossy().starts_with("GIT_"){cmd.env_remove(key);}}
        Self{root:stage}.run_process(cmd,cancel,true)
    }
    #[cfg(not(target_os="macos"))]
    pub(crate) fn isolated_verify(_original:&Path,_stage:&Path,_command:&str,_cancel:&CancelFlag)->Result<(bool,String),String>{Err("Exact isolated verification is not supported on this platform".into())}

    fn run_process(&self,mut cmd:Command,cancel:&CancelFlag,isolated:bool)->Result<(bool,String),String>{
        if cancel.load(Ordering::SeqCst){return Err("command cancelled".into());}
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

        if isolated { kill_process_tree(pid,&mut child); }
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
                if name.eq_ignore_ascii_case(".git")||name.eq_ignore_ascii_case(".pi") || name.to_ascii_lowercase().starts_with(".env") {return Err("Private workspace metadata is not a model tool target.".into());}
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

fn positive_arg(args: &Value, key: &str) -> Result<Option<usize>, String> {
    args.get(key).map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n > 0)
        .ok_or_else(|| format!("{key} must be a positive integer"))).transpose()
}

pub(crate) fn identifier_char(c: char) -> bool { c == '_' || c.is_alphanumeric() }

pub(crate) fn lexical_match(hay: &str, needle: &str, symbol: bool) -> bool {
    if !symbol { return hay.contains(needle); }
    hay.match_indices(needle).any(|(index, _)| {
        !hay[..index].chars().next_back().is_some_and(identifier_char) &&
        !hay[index + needle.len()..].chars().next().is_some_and(identifier_char)
    })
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
    fn model_cannot_change_saved_verification_mode_or_command(){
        let scratch=Scratch::new("verify-authority");
        let registry=ToolRegistry{root:scratch.path().to_path_buf()};
        let original=protocol::task_scope::append_sandboxed_verify("## Goal\nOld\n","true",&[]).unwrap();
        std::fs::write(scratch.path().join("PROJECT_DIRECTION.md"),&original).unwrap();
        let basis=protocol::direction::snapshot(scratch.path()).unwrap();
        assert!(registry.write_direction(&basis,"write",&json!({"content":"## Goal\nOld\n## Verify Command\ntrue\n"})).is_err());
        assert!(registry.write_direction(&basis,"write",&json!({"content":original.replace("true","false")})).is_err());
        assert_eq!(std::fs::read_to_string(scratch.path().join("PROJECT_DIRECTION.md")).unwrap(),original);
        assert!(registry.write_direction(&basis,"write",&json!({"content":original.replace("Old","New")})).is_ok());
        assert!(registry.resolve(".PI/sessions/private").is_err());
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

    #[test]
    fn focused_read_preserves_source_and_validates_boundaries() {
        let scratch = Scratch::new("focused-read");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        let source = "// first\r\npub fn retry_count(n:u32)->u32 {\r\n    n\r\n}\r\n// final";
        std::fs::write(scratch.path().join("lib.rs"), source).unwrap();
        assert_eq!(registry.execute("read", &json!({"path":"lib.rs"})).unwrap().output, source);
        let output = registry.execute("read", &json!({"path":"lib.rs","start_line":2,"end_line":4})).unwrap().output;
        assert!(output.starts_with("lib.rs:2-4 of 5 lines"));
        assert_eq!(output.split_once('\n').unwrap().1, "pub fn retry_count(n:u32)->u32 {\r\n    n\r\n}\r\n");
        let output = registry.execute("read", &json!({"path":"lib.rs","start_line":5})).unwrap().output;
        assert_eq!(output.split_once('\n').unwrap().1, "// final");
        for args in [json!({"path":"lib.rs","start_line":0}),json!({"path":"lib.rs","start_line":6}),json!({"path":"lib.rs","start_line":4,"end_line":3}),json!({"path":"../lib.rs","start_line":2})] {
            assert!(registry.execute("read",&args).is_err());
        }
        std::fs::write(scratch.path().join("long.rs"), "line\n".repeat(500)).unwrap();
        let output = registry.execute("read", &json!({"path":"long.rs","start_line":3,"end_line":500})).unwrap().output;
        assert!(output.contains("long.rs:3-402 of 500 lines; requested range limited to 400 lines"));
        assert_eq!(output.split_once('\n').unwrap().1.lines().count(),400);
    }

    #[test]
    fn lexical_symbol_search_preserves_real_lines_and_surrounding_context() {
        let scratch = Scratch::new("lexical-symbol");
        let registry = ToolRegistry { root: scratch.path().to_path_buf() };
        std::fs::write(scratch.path().join("lib.rs"), "fn retry_counter() {}\nfn retry_count() {\n    // here\n}\nfn run() { retry_count(); }\n// retry_count is lexical even in comments\nfn not_retry_count() {}\nfn retry_counté() {}\n").unwrap();
        let result = registry.execute("grep", &json!({"pattern":"retry_count","symbol":true,"context_lines":1})).unwrap().output;
        assert!(result.contains("lib.rs:2: fn retry_count() {"));
        assert!(result.contains("lib.rs:5: fn run() { retry_count(); }"));
        assert!(result.contains("lib.rs:6: // retry_count is lexical even in comments"));
        assert!(result.contains("lib.rs-3-     // here"));
        assert!(!result.contains("lib.rs:1:") && !result.contains("lib.rs:7:") && !result.contains("lib.rs:8:"));
        let limited=registry.execute("grep", &json!({"pattern":"retry_count","symbol":true,"max_matches":1})).unwrap().output;
        assert!(limited.contains("lib.rs:2:") && limited.contains("Search output limited"));
        assert!(!limited.contains("lib.rs:5:"));
        assert!(registry.execute("grep", &json!({"pattern":"fn retry_count","symbol":true})).is_err());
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
