#!/usr/bin/env python3
"""Optional real-model dogfood on a disposable Rust fixture; never reads project source or changes presets."""
import argparse,json,os,pathlib,shutil,subprocess,tempfile,urllib.request
ROOT=pathlib.Path(__file__).resolve().parents[1]
def saved_key(endpoint):
    home=pathlib.Path.home()
    candidates=[]
    for p in [home/".pi/presets.json",home/".pi/settings.json",ROOT/".pi/settings.json"]:
        try:
            data=json.loads(p.read_text())
            candidates.extend(data if isinstance(data,list) else [data])
        except (OSError,ValueError):pass
    for item in candidates:
        if str(item.get("base_url","")).rstrip("/")==endpoint.rstrip("/") and item.get("api_key"):
            return item["api_key"]
    return None
def git(path,*args):
    subprocess.run(["git","-C",str(path),"-c","user.name=Dogfood","-c","user.email=dogfood@example.invalid",*args],check=True,stdout=subprocess.DEVNULL)
def run(bundle,home,env,phase=None):
    myenv=dict(env)
    if phase:myenv["AGENT_MAX_DOGFOOD_PHASE"]=phase
    result=subprocess.run([bundle/"Contents/MacOS/Agent Max"],cwd=home,env=myenv,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=360,text=True)
    summaries=[json.loads(line.split("Dogfood summary: ",1)[1]) for line in result.stdout.splitlines() if line.startswith("Dogfood summary: ")]
    return {"exit":result.returncode,"summary":summaries[-1] if summaries else {"error":"No completed UI evidence"}}
def main():
    parser=argparse.ArgumentParser();parser.add_argument("--base-url",required=True);parser.add_argument("--model",required=True)
    parser.add_argument("--evidence-dir",type=pathlib.Path,required=True);args=parser.parse_args()
    endpoint=args.base_url.rstrip("/")
    key=saved_key(endpoint)
    if not key:raise SystemExit("NOT RUN: no saved credential for the exact endpoint")
    req=urllib.request.Request(endpoint+"/models",headers={"Authorization":"Bearer "+key})
    try:
        with urllib.request.urlopen(req,timeout=10) as response:
            models=json.load(response)
        if args.model not in [m.get("id") for m in models.get("data",[])]:raise ValueError("model unavailable")
    except Exception as error:raise SystemExit("NOT RUN: authenticated local model unavailable ("+type(error).__name__+")")
    bundle=pathlib.Path(os.environ.get("AGENT_MAX_PACKAGE_DIR",str(ROOT/"target/release")))/"Agent Max.app"
    args.evidence_dir.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="agentmax-live-dogfood-") as temp:
        home=pathlib.Path(temp).resolve()
        project=home/"retry-kit";(project/"src").mkdir(parents=True)
        (project/"Cargo.toml").write_text('[package]\nname="retry-kit"\nversion="0.1.0"\nedition="2021"\n')
        (project/".gitignore").write_text("/target\n/.pi\n")
        (project/"src/lib.rs").write_text("pub fn retry_count(max_attempts:u32)->u32 { max_attempts + 1 }\n#[cfg(test)] mod tests { use super::*; #[test] fn respects_max_attempts(){assert_eq!(retry_count(3),3);} }\n")
        (project/"PROJECT_DIRECTION.md").write_text("Make this tiny retry-count library reliable; use cargo test as Verify Command. Only the synthetic Rust fixture, no external services.\n")
        compiler_env={**os.environ,"HOME":str(home),"RUSTUP_HOME":os.environ.get("RUSTUP_HOME",str(pathlib.Path.home()/".rustup")),"CARGO_HOME":str(home/".cargo")}
        subprocess.run(["cargo","generate-lockfile","--offline"],cwd=project,env=compiler_env,check=True,stdout=subprocess.DEVNULL)
        git(project,"init","-q");git(project,"add",".");git(project,"commit","-qm","Synthetic retry fixture")
        (home/".pi").mkdir();(home/".pi/workspaces.json").write_text(json.dumps([str(project)]))
        # The credential belongs only to this temporary profile, not tool subprocess environments.
        settings=home/".pi/settings.json"
        fd=os.open(settings,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
        with os.fdopen(fd,"w") as f:json.dump({"base_url":endpoint,"model":args.model,"api_key":key},f)
        env={**compiler_env,"AGENT_BASE_URL":endpoint,"AGENT_MODEL":args.model,"AGENT_MAX_SMOKE":"dogfood"}
        for k in ["AGENT_API_KEY","AGENT_CORE_BIN","AGENT_MAX_UPDATE_TOKEN","AGENT_MAX_UPDATE_READY_PATH","AGENT_MAX_UPDATE_HANDOFF_PATH","AGENT_MAX_ROLLBACK_STATE_PATH","AGENT_MAX_DOGFOOD_PHASE"]:
            env.pop(k,None)
        try:
            primary=run(bundle,home,env)
        except subprocess.TimeoutExpired:
            primary={"exit":1,"summary":{"error":"Real model workflow timed out"}}
        try:
            resumed=run(bundle,home,env,"resume")
        except subprocess.TimeoutExpired:
            resumed={"exit":1,"summary":{"error":"Reopen timed out"}}
        events=[json.loads(line) for log in (project/".pi/sessions").glob("*/events.ndjson") for line in log.read_text().splitlines()]
        checked=[e for e in events if e.get("type") in ["verification_observed","verification_committed","verification_skipped","commit_result"]]
        # Independent hidden test after the model has finished; it cannot pass by weakening the visible test.
        independent=project/"tests/independent.rs";independent.parent.mkdir(exist_ok=True)
        independent.write_text("use retry_kit::retry_count; #[test] fn independent_retry_contract(){for n in [0,1,3,16,u32::MAX]{assert_eq!(retry_count(n),n);}}\n")
        verification=subprocess.run(["cargo","test","--offline","--test","independent"],cwd=project,env=compiler_env,capture_output=True,text=True,timeout=45)
        report={"model":args.model,"primary":primary,"resume":resumed,"actual_verification_events":checked,
                "independent_hidden_test_passed":verification.returncode==0,
                "independent_hidden_test_output":(verification.stdout+verification.stderr)[-1200:],
                "source":(project/"src/lib.rs").read_text(),"direction":(project/"PROJECT_DIRECTION.md").read_text()}
        (args.evidence_dir/"report.json").write_text(json.dumps(report,indent=2))
        # Only synthesized session events, never settings or credentials.
        for label,root in [("desk",home/".pi/desk/sessions"),("workspace",project/".pi/sessions")]:
            for log in root.glob("*/events.ndjson"):
                dest=args.evidence_dir/label/log.parent.name;dest.mkdir(parents=True,exist_ok=True);shutil.copy2(log,dest/"events.ndjson")
        print(json.dumps(report,indent=2))
        if primary["exit"] or resumed["exit"] or not report["independent_hidden_test_passed"] or not any(e.get("type")=="verification_observed" and e.get("passed") for e in checked):
            return 1
        return 0
if __name__=="__main__":raise SystemExit(main())
