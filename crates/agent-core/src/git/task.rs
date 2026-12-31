//! Only a direct, observed write to a clean path establishes ownership.
//! Unattributed shell edits and concurrent changes stay in Review.
use super::{run_git, sanitize_commit_subject};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

struct Snapshot {
    head: String,
    branch: String,
    dirty: BTreeSet<String>,
    staged: BTreeSet<String>,
}

impl Snapshot {
    fn read(root: &Path) -> Result<Self> {
        let bytes = run_git(
            root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--no-renames",
                "-z",
                "-uall",
                "--",
                ".",
                ":(exclude).pi",
            ],
        )?;
        let status =
            std::str::from_utf8(&bytes).map_err(|_| "Non-UTF8 paths require manual review")?;
        let mut state = Self {
            head: String::new(),
            branch: String::new(),
            dirty: BTreeSet::new(),
            staged: BTreeSet::new(),
        };
        for record in status.split_terminator('\0') {
            if let Some(value) = record.strip_prefix("# branch.oid ") {
                state.head = value.into();
            } else if let Some(value) = record.strip_prefix("# branch.head ") {
                state.branch = value.into();
            } else if let Some(path) = record.strip_prefix("? ") {
                state.dirty.insert(path.into());
            } else if record.starts_with("1 ") {
                let path = record.splitn(9, ' ').nth(8).ok_or("Malformed git status")?;
                if record.as_bytes()[2] != b'.' {
                    state.staged.insert(path.into());
                }
                state.dirty.insert(path.into());
            } else if !record.starts_with('#') {
                return Err("Unresolved git state. Review changes manually.".into());
            }
        }
        state.dirty.extend(protocol::revision::local_inputs(root).ok_or("Invalid AGENT_MAX_INPUTS.txt")?);
        if state.head.is_empty() || state.branch.is_empty() {
            return Err("Cannot identify Git baseline".into());
        }
        Ok(state)
    }
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    String::from_utf8(run_git(root, args)?)
        .map(|s| s.trim_end().into())
        .map_err(|e| e.to_string())
}

fn git_dir(root: &Path) -> Result<PathBuf> {
    let dir = PathBuf::from(git_text(root, &["rev-parse", "--absolute-git-dir"])?);
    for name in [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        if dir.join(name).exists() {
            return Err("Git operation in progress".into());
        }
    }
    Ok(dir)
}

fn fingerprint(root:&Path,path:&str)->Result<String>{regular_hash(root,path)}

struct Scratch(PathBuf);
impl Scratch{
    fn new()->Result<Self>{
        static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
        let nanos=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let path=PathBuf::from("/private/tmp").join(format!("agent-max-task-{}-{nanos}-{}",std::process::id(),NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));
        #[cfg(unix)]{use std::os::unix::fs::DirBuilderExt;let mut builder=fs::DirBuilder::new();builder.mode(0o700).create(&path).map_err(|e|e.to_string())?;}
        #[cfg(not(unix))]fs::create_dir(&path).map_err(|e|e.to_string())?;
        Ok(Self(path))
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn public_relative(path:&str)->bool{
    !path.is_empty()&&Path::new(path).components().all(|c|if let std::path::Component::Normal(n)=c{let n=n.to_string_lossy();!n.eq_ignore_ascii_case(".git")&&!n.eq_ignore_ascii_case(".pi")&&!n.to_ascii_lowercase().starts_with(".env")}else{false})&&Path::new(path).components().collect::<PathBuf>().to_str()==Some(path)
}
fn output_path(raw:&str)->Option<String>{
    let mut path=PathBuf::new();for part in Path::new(raw).components(){match part{std::path::Component::CurDir=>{},std::path::Component::Normal(value)=>path.push(value),_=>return None}}
    let path=path.to_str()?.to_owned();public_relative(&path).then_some(path)
}
/// Git reports actual directory-entry spellings, not a model's aliases. On
/// case-insensitive/normalizing filesystems, a different spelling may resolve
/// to the same inode and bypass lexical dirty/scratch-scope comparisons.
fn exact_existing_spelling(root:&Path,path:&str)->Result<()>{
    if !public_relative(path){return Err("Private/invalid path".into());}
    let mut parent=root.to_path_buf();
    for part in Path::new(path).components(){
        let name=part.as_os_str();let candidate=parent.join(name);
        match candidate.symlink_metadata(){
            Ok(meta)=>{
                let exact=fs::read_dir(&parent).map_err(|e|e.to_string())?.filter_map(|e|e.ok()).any(|entry|entry.file_name()==name);
                if !exact{return Err(format!("Path aliases a differently spelled existing file or directory: {path}"));}
                if meta.file_type().is_symlink(){return Err(format!("Symbolic link is not an owned path: {path}"));}
            },
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>return Ok(()),
            Err(e)=>return Err(e.to_string()),
        }
        parent=candidate;
    }
    Ok(())
}
fn regular_hash(root:&Path,path:&str)->Result<String>{
    exact_existing_spelling(root,path)?;
    let mut p=root.to_path_buf();
    for c in Path::new(path).components(){p.push(c);let meta=p.symlink_metadata().map_err(|e|e.to_string())?;if meta.file_type().is_symlink(){return Err(format!("Symlink output: {path}"));}
        if p!=root.join(path)&&!meta.is_dir(){return Err(format!("Not a directory: {path}"));}}
    let meta=p.symlink_metadata().map_err(|e|e.to_string())?;
    if !meta.is_file(){return Err(format!("Nonregular output: {path}"));}
    #[cfg(unix)]{use std::os::unix::fs::MetadataExt;if meta.nlink()!=1{return Err(format!("Hardlink output: {path}"));}}
    let hash=git_text(root,&["hash-object","--no-filters","--",path])?;
    #[cfg(unix)]{use std::os::unix::fs::PermissionsExt;Ok(format!("{}:{:o}",hash,meta.permissions().mode()&0o777))}
    #[cfg(not(unix))]Ok(hash)
}
fn set_safe_permissions(target:&Path,source:&Path)->Result<()>{
    let mut permissions=source.symlink_metadata().map_err(|e|e.to_string())?.permissions();
    #[cfg(unix)]{use std::os::unix::fs::PermissionsExt;permissions.set_mode(permissions.mode()&0o777);}
    fs::set_permissions(target,permissions).map_err(|e|e.to_string())
}
fn ignored(base:&Path,path:&str)->bool{
    std::process::Command::new("/usr/bin/git").args(["check-ignore","-q","--",path]).current_dir(base).env_clear().env("PATH","/usr/bin:/bin:/usr/sbin:/sbin").env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CONFIG_GLOBAL","/dev/null").status().is_ok_and(|s|s.success())
}
/// Copy-on-write on APFS. Fall back to the portable byte copy and retain
/// the same before/after content checks; never use hard links to live inputs.
fn copy_snapshot_input(source:&Path,dest:&Path)->Result<()>{
    #[cfg(target_os="macos")] {
        use std::os::unix::ffi::OsStrExt;
        let src=std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|e|e.to_string())?;
        let dst=std::ffi::CString::new(dest.as_os_str().as_bytes()).map_err(|e|e.to_string())?;
        // Source was checked as a regular, exact-spelling non-symlink file.
        // clonefile creates an independent inode; the hash is checked again.
        if unsafe{libc::clonefile(src.as_ptr(),dst.as_ptr(),0)}==0{return Ok(());}
    }
    fs::copy(source,dest).map(|_|()).map_err(|e|e.to_string())
}
/// A private copy of precisely the Git-visible regular source inputs. New
/// artifacts exist only here until an explicit task output is imported.
struct Isolated { scratch:Scratch, stage:PathBuf, inputs:BTreeMap<String,String>, revision:protocol::revision::Revision }
impl Isolated{
    fn new(root:&Path)->Result<Self>{Self::with_scratch(root,Scratch::new()?)}
    fn for_task(root:&Path,persistent:&Path)->Result<Self>{
        // Keep the compiler's source pathname stable within a task while
        // replacing the source copy on every call. Never reuse source edits.
        let path=persistent.join("snapshot");
        fs::create_dir(&path).map_err(|e|format!("Cannot prepare a fresh task snapshot: {e}"))?;
        Self::with_scratch(root,Scratch(path))
    }
    fn with_scratch(root:&Path,scratch:Scratch)->Result<Self>{
        let revision=protocol::revision::capture(root).ok_or("Cannot pin workspace revision")?;
        let stage=scratch.0.join("work").join(root.file_name().ok_or("Workspace has no name")?);fs::create_dir_all(&stage).map_err(|e|e.to_string())?;
        let mut inputs=BTreeMap::new();
        let listed=run_git(root,&["ls-files","-z","--cached","--others","--exclude-standard"])?;
        let text=std::str::from_utf8(&listed).map_err(|_|"Non-UTF8 workspace paths cannot be isolated")?;
        let explicit=protocol::revision::local_inputs(root).ok_or("Invalid AGENT_MAX_INPUTS.txt")?;
        let paths=text.split_terminator('\0').chain(explicit.iter().map(String::as_str)).collect::<BTreeSet<_>>();
        for path in paths{
            if !public_relative(path){continue;}
            let source=root.join(path);
            if !source.exists(){continue;}
            let observed=regular_hash(root,path)?;
            let dest=stage.join(path);if let Some(parent)=dest.parent(){fs::create_dir_all(parent).map_err(|e|e.to_string())?;}
            copy_snapshot_input(&source,&dest)?;
            if regular_hash(&stage,path)?!=observed{return Err(format!("Snapshot changed while copying {path}"));}
            inputs.insert(path.to_owned(),observed);
        }
        if protocol::revision::capture(root).as_ref()!=Some(&revision){return Err("Workspace changed during shell snapshot".into());}
        let result=Self{scratch,stage,inputs,revision};result.reset_git()?;Ok(result)
    }
    fn reset_git(&self)->Result<()>{
        // Never run host Git with command-written settings/hooks or gitdir pointers.
        let git=self.stage.join(".git");if let Ok(meta)=git.symlink_metadata(){if meta.is_dir(){fs::remove_dir_all(&git)}else{fs::remove_file(&git)}.map_err(|e|e.to_string())?;}
        let clean_git=std::process::Command::new("/usr/bin/git").args(["init","-q","--template="]).current_dir(&self.stage).env_clear().env("PATH","/usr/bin:/bin:/usr/sbin:/sbin").env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CONFIG_GLOBAL","/dev/null").output().map_err(|e|e.to_string())?;
        if !clean_git.status.success(){return Err("Cannot initialize disposable workspace metadata".into());}Ok(())
    }
    fn run(&self,root:&Path,command:&str,cancel:&crate::http::CancelFlag,persistent:&Path)->Result<(bool,String)>{crate::tools::ToolRegistry::isolated_command(root,&self.stage,&self.scratch.0,command,cancel,persistent)}
    fn current(&self,root:&Path)->bool{protocol::revision::capture(root).as_ref()==Some(&self.revision)}
}

/// A Verify is a check on exact source inputs, never a file-import operation.
/// New artifacts are discarded; if the command rewrites any source input its
/// exit status is not evidence that the original snapshot passed.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ScratchOutput{pub path:String,pub directory:bool}
pub struct PreparedVerification {
    isolated:Isolated,
    writable:Option<Vec<(PathBuf,bool)>>,
}
pub enum VerifyPreparationError { Snapshot(String), Scratch(String) }
impl VerifyPreparationError {
    pub fn message(self)->String{match self{Self::Snapshot(e)|Self::Scratch(e)=>e}}
}
impl PreparedVerification {
    pub fn prepare(root:&Path,sandboxed:bool,scratch_outputs:&[ScratchOutput])->std::result::Result<Self,VerifyPreparationError>{
        let isolated=Isolated::new(root).map_err(VerifyPreparationError::Snapshot)?;
        let writable=if sandboxed {
            let result=(||->Result<Vec<(PathBuf,bool)>>{
                let mut writable=BTreeMap::new();
                for output in scratch_outputs{
                    let relative=output_path(&output.path).ok_or_else(||format!("Invalid verification scratch path: {}",output.path))?;
                    exact_existing_spelling(&isolated.stage,&relative)?;
                    let path=Path::new(&relative);
                    // A formerly transient file may now be a committed/copied input.
                    // It stays immutable: the old scratch declaration grants no write.
                    if !output.directory&&isolated.inputs.contains_key(&relative){continue;}
                    if isolated.inputs.keys().any(|input|{let input=Path::new(input);path.starts_with(input)||input.starts_with(path)}){return Err(format!("Verification scratch path overlaps copied source: {relative}"));}
                    let full=isolated.stage.join(path);
                    if writable.insert(full,output.directory).is_some_and(|old|old!=output.directory){return Err(format!("Conflicting verification scratch kinds: {relative}"));}
                }
                for (full,directory) in &writable{
                    if !directory&&writable.keys().any(|other|other!=full&&other.starts_with(full)){return Err(format!("File scratch cannot own child paths: {}",full.display()));}
                    // Parents contain no changed input. A declared directory is
                    // explicitly prepared so tools need not create random temporary
                    // siblings outside its allowed subtree. File outputs stay absent.
                    if let Some(parent)=full.parent(){fs::create_dir_all(parent).map_err(|e|e.to_string())?;}
                    if *directory{fs::create_dir_all(full).map_err(|e|e.to_string())?;}
                }

                Ok(writable.into_iter().collect())
            })().map_err(VerifyPreparationError::Scratch)?;
            Some(result)
        }else{None};
        Ok(Self{isolated,writable})
    }
    pub fn current(&self,root:&Path)->bool{self.isolated.current(root)}
    /// Admit exact copied input paths and create the private scratch files
    /// before exposing an attempted native check. Invalid plans never count
    /// as executed verification.
    pub fn prepare_plan(root:&Path,plan:&protocol::planning::TemporaryCheckPlan)->std::result::Result<PreparedTemporaryPlan,VerifyPreparationError>{
        if !plan.valid(){return Err(VerifyPreparationError::Scratch("Invalid temporary check plan".into()));}
        let prepared=Self::prepare(root,true,&[])?;
        let admitted=(||->Result<PreparedTemporaryPlan>{
            use protocol::planning::TemporaryCheckArg;
            use std::io::Write;
        let scratch=prepared.isolated.scratch.0.canonicalize().map_err(|e|e.to_string())?;
        let stage=prepared.isolated.stage.canonicalize().map_err(|e|e.to_string())?;
        let home=scratch.join("home");fs::create_dir(&home).map_err(|e|e.to_string())?;
        let check=home.join("check");fs::create_dir(&check).map_err(|e|e.to_string())?;
        // No process is running while the host prepares files. Check actual
        // filesystem spelling both before and after creating each parent.
        for file in &plan.files{
            exact_existing_spelling(&check,&file.path)?;
            let full=check.join(&file.path);
            if let Some(parent)=full.parent(){fs::create_dir_all(parent).map_err(|e|e.to_string())?;}
            exact_existing_spelling(&check,&file.path)?;
            let mut target=fs::OpenOptions::new().write(true).create_new(true).open(&full).map_err(|e|format!("Cannot create private check file: {e}"))?;
            target.write_all(file.content.as_bytes()).map_err(|e|e.to_string())?;
            if full.canonicalize().ok().as_ref()!=Some(&full)||!full.symlink_metadata().is_ok_and(|m|m.is_file()){return Err("Temporary check file alias or nonregular entry".into());}
        }
        // Validate every source argument before executing the first step.
        // The copied root is allowed; a named path must actually represent
        // a Git-visible copied input or an ancestor of one of those inputs.
        let mut resolved=Vec::new();
        for step in &plan.steps{
            let mut args=Vec::new();
            for arg in &step.args{
                match arg{
                    TemporaryCheckArg::Literal(value)=>args.push(std::ffi::OsString::from(value)),
                    TemporaryCheckArg::Source{source}=>{
                        let value=if source=="."{stage.clone()}else{
                            exact_existing_spelling(&stage,source)?;
                            let relative=Path::new(source);let full=stage.join(relative);
                            if full.canonicalize().ok().as_ref()!=Some(&full){return Err(format!("Source argument is not an exact copied path: {source}"));}
                            let meta=full.symlink_metadata().map_err(|e|e.to_string())?;
                            if !(meta.is_file()&&prepared.isolated.inputs.contains_key(source)
                                ||meta.is_dir()&&prepared.isolated.inputs.keys().any(|input|Path::new(input).starts_with(relative))){
                                return Err(format!("Source argument is not a copied input: {source}"));
                            }
                            full
                        };
                        args.push(value.into_os_string());
                    }
                }
            }
            resolved.push(args);
        }
            Ok(PreparedTemporaryPlan{prepared,scratch,stage,check,plan:plan.clone(),resolved})
        })().map_err(VerifyPreparationError::Scratch)?;
        if !admitted.current(root){return Err(VerifyPreparationError::Snapshot("Workspace changed during temporary check admission".into()));}
        Ok(admitted)
    }
    pub fn run(self,root:&Path,command:&str,cancel:&crate::http::CancelFlag)->Result<(bool,String,bool)>{
        if !self.current(root){return Err("Workspace changed before prepared verification started".into());}
        if cancel.load(std::sync::atomic::Ordering::SeqCst){return Err("Verification cancelled".into());}
        let (passed,output)=if let Some(writable)=&self.writable{
            crate::tools::ToolRegistry::sandboxed_verify(root,&self.isolated.stage,&self.isolated.scratch.0,command,cancel,writable)?
        }else{crate::tools::ToolRegistry::isolated_verify(root,&self.isolated.stage,command,cancel)?};
        self.finish_check(root,cancel,passed,output)
    }
    fn finish_check(self,root:&Path,cancel:&crate::http::CancelFlag,passed:bool,mut output:String)->Result<(bool,String,bool)>{
        if cancel.load(std::sync::atomic::Ordering::SeqCst){return Err("Verification cancelled".into());}
        self.isolated.reset_git()?;
        let changed=self.isolated.inputs.iter().find(|(path,digest)|regular_hash(&self.isolated.stage,path).as_ref()!=Ok(*digest)).map(|(path,_)|path.clone());
        let stable=changed.is_none()&&self.isolated.current(root);
        if let Some(path)=changed{output.push_str(&format!("\nVerification modified or deleted source input {path}; no changes imported and no valid pass recorded."));}
        else if !stable{output.push_str("\nLive workspace changed during verification; no valid pass recorded.");}
        else{output.push_str("\nVerification ran in the exact source snapshot; generated artifacts discarded.");}
        Ok((passed&&stable,output,stable))
    }
}
/// An admitted immutable snapshot plus the exact typed execution plan.
/// The plan cannot be reinterpreted or substituted after admission.
pub struct PreparedTemporaryPlan {
    prepared:PreparedVerification,
    scratch:PathBuf,
    stage:PathBuf,
    check:PathBuf,
    plan:protocol::planning::TemporaryCheckPlan,
    resolved:Vec<Vec<std::ffi::OsString>>,
}
impl PreparedTemporaryPlan{
    pub fn current(&self,root:&Path)->bool{self.prepared.current(root)}
    pub fn run(self,root:&Path,cancel:&crate::http::CancelFlag)->Result<(bool,String,bool)>{
        use std::sync::atomic::Ordering;
        let mut output=String::new();let mut passed=true;
        for (index,(step,args)) in self.plan.steps.iter().zip(&self.resolved).enumerate(){
            if cancel.load(Ordering::SeqCst){return Err("Verification cancelled".into());}
            if !self.current(root){return Err("Workspace changed before the next temporary check step".into());}
            let attempt=(||->Result<(bool,String)>{
                if let Some(path)=step.program.strip_prefix("./"){
                    exact_existing_spelling(&self.check,path)?;
                    let executable=self.check.join(path);
                    if executable.canonicalize().ok().as_ref()!=Some(&executable)||!executable.symlink_metadata().is_ok_and(|m|m.is_file()){return Err("Check step is not an exact private scratch executable".into());}
                }
                crate::tools::ToolRegistry::sandboxed_plan_step(root,&self.stage,&self.scratch,&self.check,&step.program,args,cancel)
            })();
            if cancel.load(Ordering::SeqCst){return Err("Verification cancelled".into());}
            // The plan was admitted, so unavailable executable, spawn or
            // actual process failure is an unsuccessful execution attempt,
            // not a path validation correction or manufactured verdict.
            let (ok,text)=attempt.unwrap_or_else(|error|(false,format!("Check step could not execute successfully: {error}")));
            output.push_str(&format!("Step {} ({}): {}\n",index+1,step.program,if ok{"passed"}else{"failed"}));
            output.push_str(&text);output.push('\n');
            if !ok{passed=false;break;}
        }
        self.prepared.finish_check(root,cancel,passed,output)
    }
}
pub fn verify_snapshot(root:&Path,command:&str,cancel:&crate::http::CancelFlag,sandboxed:bool,scratch_outputs:&[ScratchOutput])->Result<(bool,String,bool)>{
    PreparedVerification::prepare(root,sandboxed,scratch_outputs).map_err(VerifyPreparationError::message)?.run(root,command,cancel)
}

pub struct Task {
    root: PathBuf,
    start: Result<Snapshot>,
    owned: BTreeMap<String, String>,
    conflict: Option<String>,
    checkpoint: Option<(String, protocol::recovery::Pending)>,
    command_scratch: Option<Scratch>,
}

impl Task {
    pub fn begin(root: &Path) -> Self {
        Self {
            root: root.into(),
            start: Snapshot::read(root),
            owned: BTreeMap::new(),
            conflict: None,
            checkpoint: None,
            command_scratch: None,
        }
    }

    fn ownership(&self) -> Option<protocol::recovery::Ownership> {
        let start=self.start.as_ref().ok()?;
        Some(protocol::recovery::Ownership { head:start.head.clone(), branch:start.branch.clone(), initial_dirty:start.dirty.clone(), initial_staged:start.staged.clone(), owned:self.owned.clone(), conflict:self.conflict.clone() })
    }

    pub fn attach_checkpoint(&mut self, session: String, pending: protocol::recovery::Pending) -> Result<()> {
        self.checkpoint=Some((session,pending));
        self.checkpoint_stage("Starting task")
    }
    /// Adopt the same checkpoint atomically; do not delete old ownership or create a second file.
    pub fn adopt_checkpoint(&mut self,session:String,prior:&protocol::recovery::Pending,mut next:protocol::recovery::Pending)->Result<()> {
        next.ownership=self.ownership();
        prior.replace(&self.root,&session,&next).map_err(|e|format!("Cannot adopt interrupted task: {e}"))?;
        self.checkpoint=Some((session,next));
        Ok(())
    }
    pub fn local_check(&self)->Option<&protocol::recovery::LocalCheck>{
        self.checkpoint.as_ref().and_then(|(_,pending)|pending.local_check.as_ref())
    }
    pub fn pin_local_check(&mut self,check:protocol::recovery::LocalCheck)->Result<()> {
        if !check.valid(){return Err("Invalid confined local check".into());}
        let Some((_,pending))=self.checkpoint.as_mut() else{return Err("Missing ownership checkpoint".into());};
        if pending.local_check.as_ref().is_some_and(|old|old.command!=check.command||old.scratch_outputs.iter().any(|entry|!check.scratch_outputs.contains(entry))){
            return Err("Attempted local verification cannot be replaced or narrowed".into());
        }
        pending.local_check=Some(check);
        self.checkpoint_stage("Pinned exact task-local verification")
    }
    pub fn mark_verified_uncommitted(&mut self,revision:protocol::revision::Revision)->Result<()>{
        let ownership=self.ownership();
        let (_,pending)=self.checkpoint.as_ref().ok_or("Missing ownership checkpoint")?;
        let mut exact=pending.clone();exact.ownership=ownership;
        Self::resume(&self.root,&exact)?;
        if protocol::revision::capture(&self.root).as_ref()!=Some(&revision){return Err("Verified source changed".into());}
        self.checkpoint.as_mut().unwrap().1.verified_uncommitted=Some(revision);
        self.checkpoint_stage("Actual verification passed; auto-commit disabled; exact owned outputs retained")
    }
    pub fn checkpoint_stage(&mut self, stage: &str) -> Result<()> {
        let ownership=self.ownership();
        if let Some((id,pending))=self.checkpoint.as_mut(){
            pending.stage=stage.into();pending.ownership=ownership;
            pending.save(&self.root,id).map_err(|e|format!("Cannot preserve recovery checkpoint: {e}"))?;
        }
        Ok(())
    }
    pub fn clear_checkpoint(&self) -> Result<()> {
        if let Some((id,pending))=&self.checkpoint{pending.clear(&self.root,id).map_err(|e|e.to_string())?;}
        Ok(())
    }
    /// Resume only the original task's observed regular-file outputs. No
    /// ownership is inferred from a dirty worktree or a historical shell call.
    pub fn resume(root:&Path,pending:&protocol::recovery::Pending)->Result<Self>{
        let manifest=pending.ownership.as_ref().ok_or("No recorded task ownership")?;
        if manifest.conflict.is_some(){return Err("Prior task has an unresolved ownership conflict".into());}
        let now=Snapshot::read(root)?;
        if now.head!=manifest.head||now.branch!=manifest.branch{return Err("Git baseline changed since task".into());}
        for(path,expected)in &manifest.owned{
            if manifest.initial_dirty.contains(path)||now.staged.contains(path)||fingerprint(root,path).as_ref()!=Ok(expected){return Err(format!("Recorded task bytes changed: {path}"));}
        }
        if now.dirty.difference(&manifest.initial_dirty).any(|p|!manifest.owned.contains_key(p)){return Err("Unattributed changes remain; review required".into());}
        Ok(Self{root:root.into(),start:Ok(Snapshot{head:manifest.head.clone(),branch:manifest.branch.clone(),dirty:manifest.initial_dirty.clone(),staged:manifest.initial_staged.clone()}),owned:manifest.owned.clone(),conflict:None,checkpoint:None,command_scratch:None})
    }

    /// Export only explicitly declared files from a successful disposable
    /// command. An omitted/empty outputs array imports nothing. All unseen
    /// generated artifacts and undeclared changes stay in the disposable copy.
    pub fn isolated_exec(&mut self,command:&str,declared:&[String],cancel:&crate::http::CancelFlag,allowed:impl Fn(&str)->bool)->Result<(String,Vec<String>)>{
        let root=self.root.clone();
        if self.conflict.is_some(){return Err("Task has an ownership conflict; review first".into());}
        let declared=declared.iter().map(|p|output_path(p).ok_or_else(||format!("Invalid declared output path: {p}"))).collect::<Result<BTreeSet<_>>>()?;
        if declared.iter().any(|path|!public_relative(path)||path.eq_ignore_ascii_case(protocol::direction::AUTHORITATIVE_FILE)||!allowed(path)){return Err("Declared output outside task's approved regular file paths; command not run".into());}
        if self.command_scratch.is_none(){self.command_scratch=Some(Scratch::new()?);}
        let persistent=&self.command_scratch.as_ref().unwrap().0;
        let isolated=Isolated::for_task(&root,persistent)?;
        let stage=&isolated.stage;let original=&isolated.inputs;
        let (passed,output)=isolated.run(&root,command,cancel,persistent)?;
        if !passed{return Ok((format!("{output}\nIsolated command failed; no outputs imported."),vec![]));}
        if cancel.load(std::sync::atomic::Ordering::SeqCst){return Err("Command cancelled; no outputs imported".into());}
        isolated.reset_git()?;
        let mut outputs=Vec::new();
        for path in declared{
            exact_existing_spelling(&root,&path)?;
            let digest=regular_hash(stage,&path).map_err(|e|format!("Declared output must be an existing regular file: {path} ({e}); no outputs imported"))?;
            if original.get(&path)==Some(&digest){continue;}
            if !original.contains_key(&path)&&(ignored(stage,&path)||ignored(&root,&path)){return Err(format!("Declared output is ignored: {path}; no outputs imported"));}
            let start=self.start.as_ref().map_err(Clone::clone)?;
            if start.dirty.contains(&path)||self.owned.get(&path).is_some_and(|h|fingerprint(&root,&path).as_ref()!=Ok(h)){return Err(format!("Existing user or changed task bytes at {path}; no outputs imported"));}
            let live=if root.join(&path).exists(){Some(regular_hash(&root,&path)?)}else{None};
            if live.as_ref()!=original.get(&path){return Err(format!("Workspace changed at {path}; no outputs imported"));}
            outputs.push((path,digest));
        }
        if cancel.load(std::sync::atomic::Ordering::SeqCst)||!isolated.current(&root){return Err("Workspace or cancellation changed before import".into());}
        let mut imported=Vec::new();
        for (path,digest) in outputs{
            if cancel.load(std::sync::atomic::Ordering::SeqCst){return Err("Cancelled during import; recorded outputs preserved for recovery".into());}
            if regular_hash(stage,&path)?!=digest{return Err(format!("Isolated output changed: {path}"));}
            self.before_write(&path);
            if self.conflict.is_some(){return Err("Ownership changed before import; recorded outputs preserved".into());}
            self.checkpoint_stage("Importing isolated command output")?;
            let mut cursor=root.clone();for component in Path::new(&path).components(){cursor.push(component);match cursor.symlink_metadata(){Ok(meta)=>{if meta.file_type().is_symlink()||cursor!=root.join(&path)&&!meta.is_dir(){return Err(format!("Unsafe destination: {path}"));}},Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},Err(e)=>return Err(e.to_string())}}
            let target=root.join(&path);if let Some(parent)=target.parent(){fs::create_dir_all(parent).map_err(|e|e.to_string())?;}
            // No symlink/hardlink targets; create_new protects fresh paths.
            if original.contains_key(&path){
                if regular_hash(&root,&path)?!=*original.get(&path).unwrap(){return Err(format!("Concurrent edit: {path}"));}
                fs::copy(stage.join(&path),&target).map_err(|e|e.to_string())?;set_safe_permissions(&target,&stage.join(&path))?;
            }else{
                use std::io::Write;
                let bytes=fs::read(stage.join(&path)).map_err(|e|e.to_string())?;
                let mut f=fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e|e.to_string())?;
                f.write_all(&bytes).map_err(|e|e.to_string())?;
                set_safe_permissions(&target,&stage.join(&path))?;
            }
            if regular_hash(&root,&path)?!=digest{return Err(format!("Imported bytes differ: {path}"));}
            self.wrote(&path);if self.conflict.is_some(){return Err("Imported outputs preserved; ownership journal unavailable".into());}
            imported.push(path);
        }
        Ok((format!("{output}\nIsolated command succeeded; {} declared output file(s) imported: {:?}. All other outputs discarded from project; $AGENT_MAX_TASK_SCRATCH and Cargo target persist during this task.",imported.len(),imported),imported))
    }

    pub fn conflict_reason(&self) -> Option<&str> { self.conflict.as_deref() }

    pub fn can_write(&self)->bool{self.conflict.is_none()&&(self.start.is_ok()||self.root.join(".git").symlink_metadata().is_err())}

    pub fn before_write(&mut self, path: &str) {
        if let Err(error)=exact_existing_spelling(&self.root,path){self.conflict=Some(error);return;}
        if self.start.is_err() || self.conflict.is_some() {
            return;
        }
        let clean = self.start.as_ref().is_ok_and(|s| !s.dirty.contains(path));
        let unchanged = if let Some(expected) = self.owned.get(path) {
            fingerprint(&self.root, path).as_ref() == Ok(expected)
        } else {
            Snapshot::read(&self.root).is_ok_and(|s| !s.dirty.contains(path))
        };
        if !clean || !unchanged {
            self.conflict = Some(format!(
                "{path} has edits outside this task. Review before committing."
            ));
        }
    }

    pub fn wrote(&mut self, path: &str) {
        if self.start.is_err() || self.conflict.is_some() {
            return;
        }
        match fingerprint(&self.root, path) {
            Ok(hash) => {
                self.owned.insert(path.into(), hash);
                if let Err(e)=self.checkpoint_stage("Recorded task output") {self.conflict=Some(e);}
            }
            Err(e) => self.conflict = Some(e),
        }
    }

    pub fn has_changes(&self)->bool{
        let (Ok(start),Ok(now))=(&self.start,Snapshot::read(&self.root)) else{return run_git(&self.root,&["rev-parse","--git-dir"]).is_ok();};
        now.dirty.difference(&start.dirty).next().is_some()||self.conflict.is_some()
    }

    pub fn commit(&self, title: &str) -> Result<Option<(String, String)>> {
        let Ok(start) = &self.start else {
            if run_git(&self.root, &["rev-parse", "--git-dir"]).is_ok() {
                return Err("No safe task baseline".into());
            }
            return Ok(None);
        };
        if let Some(reason) = &self.conflict {
            return Err(reason.clone());
        }
        let root = &self.root;
        let now = Snapshot::read(root)?;
        if now.head != start.head || now.branch != start.branch {
            return Err("HEAD changed during this task".into());
        }
        // Only explicitly tracked paths. Never stage a newly discovered workspace change.
        let paths: Vec<_> = now
            .dirty
            .difference(&start.dirty)
            .map(String::as_str)
            .collect();
        if paths.is_empty() {
            return Ok(None);
        }
        for &path in &paths {
            if now.staged.contains(path) || self.owned.get(path) != Some(&fingerprint(root, path)?)
            {
                return Err(format!(
                    "Unattributed change to {path}. Review before committing."
                ));
            }
        }
        let dir = git_dir(root)?;
        let subject = sanitize_commit_subject(title);
        let mut add = vec!["--literal-pathspecs", "add", "-N", "--"];
        add.extend_from_slice(&paths);
        run_git(root, &add)?;
        let mut commit = vec![
            "--literal-pathspecs",
            "commit",
            "--only",
            "-m",
            &subject,
            "--",
        ];
        commit.extend_from_slice(&paths);
        if let Err(err) = run_git(root, &commit) {
            // Clear only the intent-to-add entries this attempt introduced.
            let mut reset = vec!["--literal-pathspecs", "reset", "-q", "--"];
            reset.extend_from_slice(&paths);
            let _ = run_git(root, &reset);
            return Err(err);
        }
        Ok(Some((record(root, &dir)?, subject)))
    }
}

/// Receipt lives in the worktree's private git directory, outside versioned files.
pub(super) fn record(root: &Path, dir: &Path) -> Result<String> {
    let state = Snapshot::read(root)?;
    fs::write(
        dir.join("agent-max-undo"),
        format!("{}\n{}", state.head, state.branch),
    )
    .map_err(|e| e.to_string())?;
    Ok(state.head.chars().take(12).collect())
}

pub(super) fn undo(root: &Path) -> Result<(String, String)> {
    let dir = git_dir(root)?;
    let path = dir.join("agent-max-undo");
    let receipt = fs::read_to_string(&path).map_err(|_| "No Agent Max commit to undo")?;
    let state = Snapshot::read(root)?;
    if receipt != format!("{}\n{}", state.head, state.branch) {
        return Err("HEAD no longer matches the Agent Max commit".into());
    }
    if !git_text(root, &["branch", "-r", "--contains", &state.head])?.is_empty() {
        return Err("Commit already reachable from a remote branch".into());
    }
    let subject = git_text(root, &["log", "-1", "--pretty=%s", &state.head])?;
    let parents = git_text(root, &["log", "-1", "--pretty=%P", &state.head])?;
    let hash = if parents.is_empty() {
        run_git(root, &["update-ref", "-d", "HEAD", &state.head])?;
        "unborn".into()
    } else {
        if parents.contains(' ') {
            return Err("Cannot undo a merge".into());
        }
        run_git(
            root,
            &[
                "update-ref",
                "-m",
                "Agent Max Undo",
                "HEAD",
                &parents,
                &state.head,
            ],
        )?;
        parents.chars().take(12).collect()
    };
    let _ = fs::remove_file(path);
    Ok((hash, subject))
}

#[cfg(all(test,target_os="macos"))]
mod isolation_tests{
    use super::*;
    fn scratch_path(path:&str,directory:bool)->ScratchOutput{ScratchOutput{path:path.into(),directory}}
    fn fixture()->Scratch{
        let root=Scratch::new().unwrap();
        for args in [&["init","-q"][..],&["config","user.name","Test"],&["config","user.email","test@example.invalid"]]{run_git(&root.0,args).unwrap();}
        fs::write(root.0.join("tracked.txt"),"original").unwrap();run_git(&root.0,&["add","tracked.txt"]).unwrap();run_git(&root.0,&["commit","-qm","baseline"]).unwrap();root
    }
    #[test]
    fn scaffold_import_owns_only_isolated_outputs_and_preserves_unrelated(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();fs::write(root.0.join("human.txt"),"human work").unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        let (_output,paths)=task.isolated_exec("mkdir -p src; printf 'hello' > src/main.txt; printf 'manifest' > manifest.txt",&["manifest.txt".into(),"src/main.txt".into()],&cancel,|_|true).unwrap();
        assert_eq!(paths,vec!["manifest.txt","src/main.txt"]);assert_eq!(fs::read_to_string(root.0.join("human.txt")).unwrap(),"human work");
        assert!(task.commit("Scaffold").unwrap().is_some());assert_eq!(git_text(&root.0,&["show","--format=","--name-only","HEAD"]).unwrap(),"manifest.txt\nsrc/main.txt");
    }
    #[test]
    fn task_retains_work_scratch_and_reads_only_explicit_ignored_inputs(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();
        fs::write(root.0.join(".gitignore"),"*.bin
").unwrap();
        fs::write(root.0.join("asset.bin"),"asset bytes").unwrap();
        fs::write(root.0.join("other.bin"),"not admitted").unwrap();
        fs::write(root.0.join(protocol::revision::LOCAL_INPUTS_FILE),"asset.bin
").unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let mut task=Task::begin(&root.0);
        let (first,_)=task.isolated_exec(r#"test "$(cat asset.bin)" = "asset bytes" && test ! -e other.bin && printf '%s' "$PWD" > "$AGENT_MAX_TASK_SCRATCH/source-path" && printf saved > "$TMPDIR/artifact" && touch discarded.txt"#,&[],&cancel,|_|true).unwrap();
        assert!(first.contains("Isolated command succeeded"),"{first}");
        let (next,_)=task.isolated_exec(r#"test "$(cat "$AGENT_MAX_TASK_SCRATCH/source-path")" = "$PWD" && test "$(cat "$TMPDIR/artifact")" = saved && test ! -e discarded.txt && echo reused"#,&[],&cancel,|_|true).unwrap();
        assert!(next.contains("reused")&&next.contains("Isolated command succeeded"),"{next}");
        let (failed,_)=task.isolated_exec("false | cat",&[],&cancel,|_|true).unwrap();
        assert!(failed.contains("Isolated command failed"),"{failed}");
        assert!(task.isolated_exec("printf overwrite > asset.bin",&["asset.bin".into()],&cancel,|_|true).is_err());
        assert_eq!(fs::read_to_string(root.0.join("asset.bin")).unwrap(),"asset bytes");
    }
    #[test]
    fn task_cargo_uses_cached_dependencies_and_preserves_artifacts(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();
        fs::create_dir(root.0.join("src")).unwrap();
        fs::write(root.0.join("Cargo.toml"),r#"[package]
name = "agent_max_cache_fixture"
version = "0.1.0"
edition = "2021"
[dependencies]
serde_json = "1"
"#).unwrap();
        fs::write(root.0.join("src/lib.rs"),r#"#[test] fn uses_dep(){assert_eq!(serde_json::json!({"answer":42})["answer"],42);}"#).unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let mut task=Task::begin(&root.0);
        let (first,_)=task.isolated_exec("cargo test --offline",&[],&cancel,|_|true).unwrap();
        assert!(first.contains("1 passed")&&first.contains("Isolated command succeeded"),"{first}");
        let (next,_)=task.isolated_exec(r#"test -d "$CARGO_TARGET_DIR" && cargo test --offline"#,&[],&cancel,|_|true).unwrap();
        assert!(next.contains("1 passed")&&next.contains("Isolated command succeeded")&&!next.contains("Compiling serde_json"),"{next}");
        assert!(!root.0.join("target").exists());
    }
    #[test]
    #[ignore = "uses crates.io; run explicitly to verify dependency download"]
    fn exact_dependency_fetch_enables_offline_build(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();
        fs::create_dir(root.0.join("src")).unwrap();
        fs::write(root.0.join("Cargo.toml"),r#"[package]
name = "agent_max_fetch_fixture"
version = "0.1.0"
edition = "2021"
[dependencies]
itoa = "=1.0.1"
"#).unwrap();
        fs::write(root.0.join("src/lib.rs"),r#"#[test] fn uses_dep(){assert_eq!(itoa::Buffer::new().format(42),"42");}"#).unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let mut task=Task::begin(&root.0);
        let (fetch,_)=task.isolated_exec("cargo fetch",&[],&cancel,|_|true).unwrap();
        assert!(fetch.contains("Isolated command succeeded"),"{fetch}");
        let (test,_)=task.isolated_exec("cargo test --offline",&[],&cancel,|_|true).unwrap();
        assert!(test.contains("1 passed")&&test.contains("Isolated command succeeded"),"{test}");
    }
    #[test]
    fn actual_cargo_scaffold_is_imported_and_commit_owned(){
        let _guard=super::super::tests::lock_git_tests();
        let root=Scratch::new().unwrap();
        for args in [&["init","-q"][..],&["config","user.name","Test"],&["config","user.email","test@example.invalid"]]{run_git(&root.0,args).unwrap();}
        let direction="A new project, not owned by code task";fs::write(root.0.join("PROJECT_DIRECTION.md"),direction).unwrap();
        fs::write(root.0.join(".git/info/exclude"),"/.pi/\n").unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        let (output,paths)=task.isolated_exec("cargo init --name isolated_fixture && cargo test --offline",&[".gitignore".into(),"Cargo.toml".into(),"Cargo.lock".into(),"src/main.rs".into()],&cancel,|_|true).unwrap();
        assert!(paths.contains(&"Cargo.toml".to_owned())&&paths.contains(&"src/main.rs".to_owned())&&paths.contains(&"Cargo.lock".to_owned()),"{output}");
        assert!(task.commit("Cargo scaffold").unwrap().is_some());
        assert_eq!(git_text(&root.0,&["status","--porcelain"]).unwrap(),"?? PROJECT_DIRECTION.md");
        assert_eq!(fs::read_to_string(root.0.join("PROJECT_DIRECTION.md")).unwrap(),direction);
        assert!(!root.0.join("target").exists());
    }
    #[test]
    fn isolated_shell_denies_outside_scope_and_external_writes(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();let outside=Scratch::new().unwrap();fs::write(outside.0.join("secret"),"unchanged").unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        let cmd=format!("printf changed > '{}'; printf new > good.txt; printf no > bad.txt",outside.0.join("secret").display());
        assert!(task.isolated_exec(&cmd,&["good.txt".into(),"bad.txt".into()],&cancel,|p|p=="good.txt").is_err());assert!(!root.0.join("good.txt").exists());assert_eq!(fs::read_to_string(outside.0.join("secret")).unwrap(),"unchanged");
    }
    #[test]
    fn dirty_existing_output_and_failed_command_import_nothing(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();fs::write(root.0.join("tracked.txt"),"human edit").unwrap();
        let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        assert!(task.isolated_exec("printf wrong > tracked.txt; touch innocent.txt",&["tracked.txt".into(),"innocent.txt".into()],&cancel,|_|true).is_err());
        assert!(!root.0.join("innocent.txt").exists());assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"human edit");
        let (_,paths)=task.isolated_exec("touch failure-output; exit 9",&["failure-output".into()],&cancel,|_|true).unwrap();assert!(paths.is_empty());assert!(!root.0.join("failure-output").exists());
    }
    #[test]
    fn declared_lockfile_only_and_snapshot_verify_without_gitignore(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();fs::write(root.0.join("human.txt"),"untouched").unwrap();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        for(path,content)in [("Cargo.toml","[package]\nname = \"snapshot_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),("src/lib.rs","#[test] fn checks() { assert_eq!(2+2,4); }\n")]{task.before_write(path);let target=root.0.join(path);fs::create_dir_all(target.parent().unwrap()).unwrap();fs::write(target,content).unwrap();task.wrote(path);}
        let (_output,paths)=task.isolated_exec("cargo generate-lockfile --offline; mkdir -p target/debug; touch target/debug/arbitrary",&["Cargo.lock".into()],&cancel,|_|true).unwrap();
        assert_eq!(paths,vec!["Cargo.lock"]);assert!(!root.0.join("target").exists());assert!(!root.0.join(".gitignore").exists());
        let (passed,output,stable)=verify_snapshot(&root.0,"cargo test --offline",&cancel,false,&[]).unwrap();assert!(passed&&stable,"{output}");assert!(!root.0.join("target").exists());
        let (passed,_,stable)=verify_snapshot(&root.0,"printf never > src/lib.rs",&cancel,false,&[]).unwrap();assert!(!passed&&!stable);assert!(fs::read_to_string(root.0.join("src/lib.rs")).unwrap().contains("assert_eq"));
        let (passed,_,stable)=verify_snapshot(&root.0,"exit 3",&cancel,false,&[]).unwrap();assert!(!passed&&stable);
        assert!(task.commit("Scaffold").unwrap().is_some());assert_eq!(git_text(&root.0,&["show","--format=","--name-only","HEAD"]).unwrap(),"Cargo.lock\nCargo.toml\nsrc/lib.rs");assert_eq!(fs::read_to_string(root.0.join("human.txt")).unwrap(),"untouched");
    }
    #[test]
    fn omitted_outputs_discard_all_files_and_external_write_denied(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let outside=Scratch::new().unwrap();fs::write(outside.0.join("secret"),"keep").unwrap();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));let mut task=Task::begin(&root.0);
        let cmd=format!("printf denied > '{}'; touch discarded.txt",outside.0.join("secret").display());let (output,paths)=task.isolated_exec(&cmd,&[],&cancel,|_|true).unwrap();assert!(paths.is_empty()&&output.contains("All other outputs discarded"));assert!(!root.0.join("discarded.txt").exists());assert_eq!(fs::read_to_string(outside.0.join("secret")).unwrap(),"keep");
        assert!(task.isolated_exec("mkdir output",&["output".into()],&cancel,|_|true).is_err());assert!(!root.0.join("output").exists());
    }
    #[test]
    fn proposed_sandboxed_verify_cannot_touch_external_or_live_source(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let outside=Scratch::new().unwrap();fs::write(outside.0.join("private"),"unchanged").unwrap();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let command=format!("printf denied > '{}'; printf denied > '{}'; touch generated",outside.0.join("private").display(),root.0.join("tracked.txt").display());
        let (passed,_,stable)=verify_snapshot(&root.0,&command,&cancel,true,&[scratch_path("generated",false)]).unwrap();assert!(passed&&stable);assert_eq!(fs::read_to_string(outside.0.join("private")).unwrap(),"unchanged");assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"original");assert!(!root.0.join("generated").exists());
        let (passed,_,stable)=verify_snapshot(&root.0,"printf wrong > tracked.txt",&cancel,true,&[]).unwrap();assert!(!passed&&stable);assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"original");
    }
    #[test]
    fn sandboxed_verify_allows_only_declared_scratch_and_never_rewrites_inputs(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let (passed,_,stable)=verify_snapshot(&root.0,"touch undeclared",&cancel,true,&[]).unwrap();assert!(!passed&&stable);assert!(!root.0.join("undeclared").exists());
        let (passed,_,stable)=verify_snapshot(&root.0,"printf bad > tracked.txt && printf original > tracked.txt",&cancel,true,&[]).unwrap();assert!(!passed&&stable);assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"original");
        let (passed,_,stable)=verify_snapshot(&root.0,"printf changed > tracked.txt",&cancel,true,&[scratch_path("tracked.txt",false)]).unwrap();assert!(!passed&&stable);
        assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("tracked.txt",true)]).is_err());
        assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("tracked.txt/child",false)]).is_err());
        assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("../escape",false)]).is_err());
        let (passed,_,stable)=verify_snapshot(&root.0,"mkdir -p generated/cache; touch generated/cache/result",&cancel,true,&[scratch_path("generated/cache",true)]).unwrap();assert!(passed&&stable);assert!(!root.0.join("generated").exists());
    }
    #[test]
    fn typed_temporary_plan_compiles_and_runs_real_copied_source_and_interpreted_probe(){
        use protocol::planning::{TemporaryCheckPlan,TemporaryCheckFile,TemporaryCheckStep,TemporaryCheckArg};
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        fs::create_dir(root.0.join("src")).unwrap();
        let source="pub fn quantity(n:u32)->u32 {n+3}\n";fs::write(root.0.join("src/lib.rs"),source).unwrap();
        let before=protocol::revision::capture(&root.0).unwrap();
        let arg=|s:&str|TemporaryCheckArg::Literal(s.into());
        let step=|program:&str,args:Vec<TemporaryCheckArg>|TemporaryCheckStep{program:program.into(),args};
        let plan=TemporaryCheckPlan{purpose:"Actual compiled and interpreted assertions on exact source".into(),files:vec![
            TemporaryCheckFile{path:"src/probe.rs".into(),content:r#"include!(concat!(env!("AGENT_MAX_SOURCE_ROOT"),"/src/lib.rs"));fn main(){assert_eq!(quantity(9),12);println!("compiled assertion passed");}"#.into()},
            TemporaryCheckFile{path:"scripts/probe.py".into(),content:r#"import os,sys,pathlib
p=pathlib.Path(sys.argv[1])
assert p.read_text().strip() == 'pub fn quantity(n:u32)->u32 {n+3}'
assert p.parent.parent == pathlib.Path(os.environ['AGENT_MAX_SOURCE_ROOT'])
assert pathlib.Path(sys.argv[2]) == pathlib.Path(os.environ['AGENT_MAX_SOURCE_ROOT'])
print('interpreted assertion passed')
"#.into()},
        ],steps:vec![
            step("rustc",vec![arg("--edition"),arg("2021"),arg("src/probe.rs"),arg("-o"),arg("probe")]),
            step("./probe",vec![]),
            step("python3",vec![arg("scripts/probe.py"),TemporaryCheckArg::Source{source:"src/lib.rs".into()},TemporaryCheckArg::Source{source:".".into()}]),
        ]};
        let (passed,output,stable)=PreparedVerification::prepare_plan(&root.0,&plan).unwrap_or_else(|e|panic!("{}",e.message())).run(&root.0,&cancel).unwrap();
        assert!(passed&&stable&&output.contains("compiled assertion passed")&&output.contains("interpreted assertion passed"),"{output}");
        assert_eq!(fs::read_to_string(root.0.join("src/lib.rs")).unwrap(),source);assert_eq!(protocol::revision::capture(&root.0).unwrap(),before);
        assert!(!root.0.join("probe").exists()&&!root.0.join("scripts").exists());
    }
    #[test]
    fn typed_temporary_plan_denies_invalid_paths_external_writes_and_stops_at_first_failure(){
        use protocol::planning::{TemporaryCheckPlan,TemporaryCheckFile,TemporaryCheckStep,TemporaryCheckArg};
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let outside=Scratch::new().unwrap();
        let external=outside.0.join("private");fs::write(&external,"untouched").unwrap();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        let before=protocol::revision::capture(&root.0).unwrap();
        let arg=|s:&str|TemporaryCheckArg::Literal(s.into());let step=|program:&str,args:Vec<TemporaryCheckArg>|TemporaryCheckStep{program:program.into(),args};
        let make=|files:Vec<TemporaryCheckFile>,steps:Vec<TemporaryCheckStep>|TemporaryCheckPlan{purpose:"Exercise confinement".into(),files,steps};
        let run=|plan:&TemporaryCheckPlan|PreparedVerification::prepare_plan(&root.0,plan).map_err(VerifyPreparationError::message)?.run(&root.0,&cancel);
        for path in ["../escape","/absolute","a/../../escape",""]{
            assert!(run(&make(vec![TemporaryCheckFile{path:path.into(),content:"bad".into()}],vec![step("true",vec![])])).is_err());
        }
        for program in ["/bin/sh","../sh","./../sh"]{assert!(run(&make(vec![],vec![step(program,vec![])])).is_err());}
        for source in ["../tracked.txt","/tracked.txt",".git/config","not-copied"]{
            assert!(run(&make(vec![],vec![step("cat",vec![TemporaryCheckArg::Source{source:source.into()}])])).is_err());
        }
        let probe=TemporaryCheckFile{path:"attack.py".into(),content:r#"import pathlib,sys
for path in sys.argv[1:]:
    try:
        pathlib.Path(path).write_text('changed')
        raise SystemExit('unexpected writable path')
    except OSError:
        pass
print('both writes denied')
raise SystemExit(7)
"#.into()};
        let plan=make(vec![probe],vec![
            step("python3",vec![arg("attack.py"),TemporaryCheckArg::Source{source:"tracked.txt".into()},arg(external.to_str().unwrap()),arg(root.0.join("tracked.txt").to_str().unwrap())]),
            step("echo",vec![arg("THIS_STEP_MUST_NOT_RUN")]),
        ]);
        let (passed,output,stable)=run(&plan).unwrap();assert!(!passed&&stable&&output.contains("both writes denied")&&!output.contains("THIS_STEP_MUST_NOT_RUN")&&!output.contains("Step 2"),"{output}");
        let missing=make(vec![],vec![step("agent-max-check-program-does-not-exist",vec![]),step("echo",vec![arg("THIS_STEP_MUST_NOT_RUN")])]);
        let (passed,output,stable)=run(&missing).unwrap();assert!(!passed&&stable&&output.contains("Installed check program not found")&&!output.contains("THIS_STEP_MUST_NOT_RUN"),"{output}");
        let malformed=make(vec![],vec![step("cat",vec![TemporaryCheckArg::Source{source:"not-copied".into()}])]);
        assert!(matches!(PreparedVerification::prepare_plan(&root.0,&malformed),Err(VerifyPreparationError::Scratch(_))));

        assert_eq!(fs::read_to_string(external).unwrap(),"untouched");assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"original");assert_eq!(protocol::revision::capture(&root.0).unwrap(),before);
        // Real APFS aliases cannot turn two scratch declarations into one.
        let alias=make(vec![TemporaryCheckFile{path:"probe".into(),content:"one".into()},TemporaryCheckFile{path:"PROBE".into(),content:"two".into()}],vec![step("true",vec![])]);
        fs::write(outside.0.join("probe"),"canary").unwrap();
        if outside.0.join("PROBE").exists(){assert!(run(&alias).is_err());}
    }
    #[test]
    fn sandboxed_private_temp_supports_real_compilation_and_generated_intermediates(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        fs::create_dir(root.0.join("src")).unwrap();
        let source="pub fn quantity(n:u32)->u32 {n+3}\n";
        fs::write(root.0.join("src/lib.rs"),source).unwrap();
        let before=protocol::revision::capture(&root.0).unwrap();
        // An output directory is a generic compiler/tool contract: unknown
        // intermediate siblings stay inside the existing private temp root.
        // This compiles actual immutable copied input and executes assertions,
        // without a project-relative scratch declaration.
        let command=r#"mkdir "$TMPDIR/check-output" && { cat src/lib.rs; printf 'fn main(){ assert_eq!(quantity(0),3); assert_eq!(quantity(9),12); println!("actual check passed"); }\n'; } > "$TMPDIR/check-output/check.rs" && rustc --edition 2021 "$TMPDIR/check-output/check.rs" -o "$TMPDIR/check-output/check" && "$TMPDIR/check-output/check""#;
        let (passed,output,stable)=verify_snapshot(&root.0,command,&cancel,true,&[]).unwrap();
        assert!(passed&&stable&&output.contains("actual check passed"),"{output}");
        assert_eq!(fs::read_to_string(root.0.join("src/lib.rs")).unwrap(),source);
        assert_eq!(protocol::revision::capture(&root.0).unwrap(),before);
        assert!(!root.0.join("check-output").exists());
        // Private temp availability must not grant workspace-root writes.
        let (passed,_,stable)=verify_snapshot(&root.0,"mkdir unexpected_root_sibling",&cancel,true,&[]).unwrap();
        assert!(!passed&&stable&&!root.0.join("unexpected_root_sibling").exists());
    }
    #[test]
    fn sandboxed_fresh_cargo_verify_works_with_declared_transients(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        fs::create_dir(root.0.join("src")).unwrap();fs::write(root.0.join("Cargo.toml"),"[package]\nname = \"scratch_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();fs::write(root.0.join("src/lib.rs"),"#[test] fn check() { assert_eq!(2+2,4); }\n").unwrap();
        assert!(verify_snapshot(&root.0,"cargo test --offline",&cancel,true,&[scratch_path("src",true)]).is_err());
        let (passed,output,stable)=verify_snapshot(&root.0,"cargo test --offline",&cancel,true,&[scratch_path("Cargo.lock",false),scratch_path("target",true)]).unwrap();assert!(passed&&stable,"{output}");
        assert!(!root.0.join("target").exists());assert!(!root.0.join("Cargo.lock").exists());assert!(!root.0.join(".gitignore").exists());
        let mut task=Task::begin(&root.0);let (_,files)=task.isolated_exec("cargo generate-lockfile --offline",&["Cargo.lock".into()],&cancel,|_|true).unwrap();assert_eq!(files,vec!["Cargo.lock"]);
        let lock=fs::read(root.0.join("Cargo.lock")).unwrap();let(passed,output_text,stable)=verify_snapshot(&root.0,"cargo test --offline",&cancel,true,&[scratch_path("Cargo.lock",false),scratch_path("target",true)]).unwrap();assert!(passed&&stable,"{output_text}");assert_eq!(fs::read(root.0.join("Cargo.lock")).unwrap(),lock);assert!(!root.0.join("target").exists());
    }
    #[test]
    fn case_alias_cannot_grant_scratch_or_adopt_dirty_path(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        fs::create_dir(root.0.join("source")).unwrap();fs::write(root.0.join("source/keep.txt"),"source").unwrap();fs::write(root.0.join("tracked.txt"),"human dirty").unwrap();
        // Exercise the real filesystem's behavior, not an ASCII lowercase heuristic.
        if root.0.join("TRACKED.TXT").symlink_metadata().is_ok(){
            assert!(exact_existing_spelling(&root.0,"TRACKED.TXT").is_err());
            assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("TRACKED.TXT",false)]).is_err());
            assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("SOURCE",true)]).is_err());
            assert!(verify_snapshot(&root.0,"true",&cancel,true,&[scratch_path("SOURCE/generated",true)]).is_err());
            let mut task=Task::begin(&root.0);assert!(task.isolated_exec("printf changed > TRACKED.TXT",&["TRACKED.TXT".into()],&cancel,|_|true).is_err());
            task.before_write("TRACKED.TXT");assert!(!task.can_write());assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"human dirty");
            eprintln!("Actual case-insensitive filesystem aliases were denied");
        }else{eprintln!("Case-sensitive filesystem: aliases resolve to distinct paths");}
        assert_eq!(fs::read_to_string(root.0.join("source/keep.txt")).unwrap(),"source");
        let composed="caf\u{e9}.txt";let decomposed="cafe\u{301}.txt";
        fs::write(root.0.join(composed),"unicode").unwrap();
        if root.0.join(decomposed).symlink_metadata().is_ok(){
            let actual=fs::read_dir(&root.0).unwrap().filter_map(|entry|entry.ok()).find(|entry|matches!(entry.file_name().to_str(),Some(name)if name==composed||name==decomposed)).unwrap().file_name();
            let alias=if actual==composed{decomposed}else{composed};assert!(exact_existing_spelling(&root.0,alias).is_err());
            eprintln!("Actual Unicode-normalizing filesystem alias was denied");
        }
    }
    #[test]
    fn sandboxed_verify_denies_alias_mutate_restore_inside_stage(){
        let _guard=super::super::tests::lock_git_tests();let root=fixture();let cancel=crate::http::CancelFlag::new(std::sync::atomic::AtomicBool::new(false));
        fs::create_dir(root.0.join("source")).unwrap();fs::write(root.0.join("source/keep.txt"),"original").unwrap();
        let attacks=[
            ("hardlink","set -e; ln tracked.txt scratch/alias; printf changed > scratch/alias; printf original > scratch/alias; rm scratch/alias"),
            ("symlink","set -e; ln -s ../tracked.txt scratch/alias; printf changed > scratch/alias; printf original > scratch/alias; rm scratch/alias"),
            ("rename","set -e; mv source scratch/moved; printf changed > scratch/moved/keep.txt; printf original > scratch/moved/keep.txt; mv scratch/moved source"),
        ];
        for(name,command)in attacks{
            let(passed,output,_stable)=verify_snapshot(&root.0,command,&cancel,true,&[scratch_path("scratch",true)]).unwrap();
            eprintln!("{name}: {output}");assert!(!passed,"{name} alias allowed mutation/restoration: {output}");
            assert_eq!(fs::read_to_string(root.0.join("tracked.txt")).unwrap(),"original");assert_eq!(fs::read_to_string(root.0.join("source/keep.txt")).unwrap(),"original");
        }
    }
    #[test]
    fn exact_manifest_resume_refuses_user_rewrite_and_unknown_dirty(){
        let _guard=super::super::tests::lock_git_tests();
        let root=fixture();let session="test";fs::create_dir_all(root.0.join(".pi/sessions/test")).unwrap();let mut task=Task::begin(&root.0);
        let pending=protocol::recovery::Pending{check_history_complete:false,local_check:None,continuation_of:None,verified_uncommitted:None,task_id:Some("job".into()),authority:Some(protocol::desk::TaskAuthority::Reviewed),direction:None,title:"task".into(),description:"test".into(),stage:"start".into(),ownership:None};
        task.attach_checkpoint(session.into(),pending).unwrap();task.before_write("tracked.txt");fs::write(root.0.join("tracked.txt"),"owned").unwrap();task.wrote("tracked.txt");
        let saved=protocol::recovery::Pending::load(&root.0,session).unwrap();assert!(Task::resume(&root.0,&saved).is_ok());
        fs::write(root.0.join("unrelated.txt"),"unknown").unwrap();assert!(Task::resume(&root.0,&saved).is_err());fs::remove_file(root.0.join("unrelated.txt")).unwrap();
        fs::write(root.0.join("tracked.txt"),"user changed").unwrap();assert!(Task::resume(&root.0,&saved).is_err());
    }
}
