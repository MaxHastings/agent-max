//! A verification identity includes actual changed file bytes, not only timestamps or dirty status.
use serde::{Serialize,Deserialize};
use std::{io::Write,path::Path,process::{Command,Stdio}};
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct Revision {
    pub head: String,
    pub fingerprint: String,
}
fn git(root:&Path,args:&[&str])->Option<Vec<u8>>{
    let out=Command::new("git").env("GIT_OPTIONAL_LOCKS","0").args(["-c","core.fsmonitor=false"]).args(args).current_dir(root).output().ok()?;
    out.status.success().then_some(out.stdout)
}
/// Hash the complete Git-visible working revision. Hidden/generated ignored paths
/// and harness state are explicitly excluded; no file contents leave this process.
pub fn capture(root:&Path)->Option<Revision>{
    let status=git(root,&["status","--porcelain=v2","--branch","--no-renames","-z","-uall","--",".",":(exclude).pi"])?;
    let text=std::str::from_utf8(&status).ok()?;
    let mut head=None;let mut components=Vec::new();
    for entry in text.split_terminator('\0'){
        if let Some(value)=entry.strip_prefix("# branch.oid "){head=Some(value.to_owned());continue;}
        if entry.starts_with('#'){continue;}
        let path=if let Some(path)=entry.strip_prefix("? "){path}else if entry.starts_with("1 "){entry.splitn(9,' ').nth(8)?}else{return None;};
        let full=root.join(path);
        let digest=match full.symlink_metadata(){
            Ok(m) if m.is_file()=>String::from_utf8(git(root,&["hash-object","--no-filters","--",path])?).ok()?,
            Ok(m) if m.file_type().is_symlink()=>format!("symlink:{:?}",std::fs::read_link(full).ok()?),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>"deleted".into(),
            _=>return None,
        };
        components.push((entry.to_owned(),digest));
    }
    components.sort_unstable();
    let bytes=serde_json::to_vec(&components).ok()?;
    let mut child=Command::new("git").arg("hash-object").arg("--stdin").current_dir(root)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    child.stdin.take()?.write_all(&bytes).ok()?;
    let out=child.wait_with_output().ok()?;
    if !out.status.success(){return None;}
    Some(Revision{head:head?,fingerprint:String::from_utf8(out.stdout).ok()?.trim().into()})
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn dirty_same_size_edit_changes_exact_revision(){
        let root=std::env::temp_dir().join(format!("desk-revision-{}",std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(git(&root,&["init","-q"]).is_some());
        std::fs::write(root.join("a"),"aaaa\n").unwrap();
        let first=capture(&root).unwrap();
        std::fs::write(root.join("a"),"bbbb\n").unwrap();
        let second=capture(&root).unwrap();
        assert_ne!(first,second);
        assert_eq!(second,capture(&root).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
}
