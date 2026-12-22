#!/usr/bin/env python3
"""Real packaged self-update and rollback on two isolated profiles. Never touches /Applications."""
import json, os, pathlib, shutil, subprocess, tempfile, time
ROOT=pathlib.Path(__file__).resolve().parents[1]
BUNDLE=pathlib.Path(os.environ.get("AGENT_MAX_PACKAGE_DIR",str(ROOT/"target/release")))/"Agent Max.app"
OLD_BUNDLE=pathlib.Path(os.environ.get("AGENT_MAX_SMOKE_OLD_BUNDLE",str(BUNDLE)))

def wait_for(fn,timeout=70):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        result=fn()
        if result:return result
        time.sleep(.1)
    raise TimeoutError("update fixture did not reach expected state")

def records(path):
    return [json.loads(line) for line in path.read_text().splitlines()]

def owned_processes(bundle):
    names=[str(bundle/"Contents/MacOS/Agent Max"),str(bundle/"Contents/MacOS/agent-core")]
    result=[]
    for line in subprocess.check_output(["/bin/ps","-axo","pid=,command="],text=True).splitlines():
        parts=line.strip().split(None,1)
        if len(parts)==2 and any(parts[1]==n or parts[1].startswith(n+" ") for n in names):
            result.append(int(parts[0]))
    return result

def fixture(fail):
    with tempfile.TemporaryDirectory(prefix="agentmax-packaged-update-") as temp:
        case=pathlib.Path(temp).resolve()
        home=case/"home";profile=home/".pi/desk";sessions=profile/"sessions"
        prior=sessions/"20260101-000000-000-1";newer=sessions/"20260102-000000-000-1"
        prior.mkdir(parents=True);newer.mkdir()
        event_log=prior/"events.ndjson"
        original=[
            {"type":"turn_started","turn_id":1,"prompt":"Our original Desk conversation"},
            {"type":"assistant_delta","turn_id":1,"text":"The conversation survives the update."},
            {"type":"turn_completed","turn_id":1},
        ]
        event_log.write_text("".join(json.dumps(e)+"\n" for e in original))
        (newer/"events.ndjson").write_text(json.dumps({"type":"turn_started","turn_id":2,"prompt":"A different thread"})+"\n")
        (profile/"last-session").write_text(prior.name)
        policy={"enabled":False,"interval_minutes":60,"grants":[]}
        (profile/"policy.json").write_text(json.dumps(policy))
        (profile/"review.json").write_text(json.dumps({"observed_through":7,"last_review_at":123,"attempts":[]}))
        initial_policy=(profile/"policy.json").read_bytes()
        initial_review=(profile/"review.json").read_bytes()
        project=home/"project";pending=project/".pi/sessions/pending/pending.json"
        pending.parent.mkdir(parents=True)
        pending.write_text(json.dumps({"title":"Preserve pending task","description":"Pending fixture","stage":"Started write"}))
        pending_bytes=pending.read_bytes()
        (home/".pi/workspaces.json").write_text(json.dumps([str(project)]))
        target=case/"old/Agent Max.app";candidate=case/"candidate/Agent Max.app"
        for bundle,generation in [(target,"old"),(candidate,"candidate")]:
            shutil.copytree(OLD_BUNDLE if generation=="old" else BUNDLE,bundle)
            resource=bundle/"Contents/Resources/update-smoke-generation.txt"
            resource.write_text(generation)
            subprocess.run(["/usr/bin/codesign","--force","--sign","-",str(bundle)],check=True,capture_output=True)
            subprocess.run(["/usr/bin/codesign","--verify","--deep","--strict",str(bundle)],check=True,capture_output=True)
        env={**os.environ,"HOME":str(home),"AGENT_MODEL":"update-fixture","AGENT_BASE_URL":"http://127.0.0.1:1/v1",
             "AGENT_MAX_UPDATE_SMOKE_CANDIDATE":str(candidate)}
        for name in ["AGENT_MAX_SMOKE","AGENT_CORE_BIN","AGENT_MAX_UPDATE_TOKEN","AGENT_MAX_UPDATE_READY_PATH","AGENT_MAX_UPDATE_HANDOFF_PATH","AGENT_API_KEY"]:
            env.pop(name,None)
        if fail:env["AGENT_MAX_UPDATE_SMOKE_FAIL"]="1"
        else:env.pop("AGENT_MAX_UPDATE_SMOKE_FAIL",None)
        log=case/"old.log"
        with log.open("w") as output:
            old=subprocess.Popen([target/"Contents/MacOS/Agent Max"],cwd=profile,env=env,stdout=output,stderr=output)
            try:
                def get_receipt():
                    paths=list((profile/"update").glob("*/receipt.json"))
                    return paths[0] if paths else None
                receipt_path=wait_for(get_receipt)
                receipt=json.loads(receipt_path.read_text())
                expected="rolled_back" if fail else "installed"
                assert receipt["status"]==expected,receipt
                dir=receipt_path.parent
                assert (dir/"armed").is_file()
                assert (dir/"swapped").is_file()
                assert (dir/"ready").exists()!=fail
                assert old.wait(timeout=10)==0
                assert (target/"Contents/Resources/update-smoke-generation.txt").read_text()==("old" if fail else "candidate")
                assert pathlib.Path(receipt["backup_bundle"]).is_dir()
                assert records(event_log)[:len(original)]==original
                assert (profile/"last-session").read_text()==prior.name
                assert (profile/"policy.json").read_bytes()==initial_policy and (profile/"review.json").read_bytes()==initial_review
                assert pending.read_bytes()==pending_bytes
                assert json.loads((dir/"state.json").read_text())["session"]==prior.name
                assert json.loads((dir/"state.json").read_text())["drafts"]["text"]=="unsent smoke draft"
                wait_for(lambda:len(owned_processes(target))>=2,timeout=15)
                if fail:wait_for(lambda:(dir/"rollback-restored").is_file(),timeout=15)
                print("Packaged Agent Max",expected,"— same Desk session, draft handoff, permissions and pending task preserved",flush=True)
            except Exception:
                print(log.read_text(),flush=True)
                for helper_log in (profile/"update").glob("*/helper.log"):print(helper_log.read_text(),flush=True)
                raise
            finally:
                for pid in owned_processes(target):
                    if pid!=os.getpid():
                        try:os.kill(pid,15)
                        except ProcessLookupError:pass
                if old.poll() is None:old.terminate()
                try:old.wait(timeout=5)
                except subprocess.TimeoutExpired:old.kill();old.wait()
                time.sleep(.5)

if __name__=="__main__":
    assert BUNDLE.exists(),"Run scripts/bundle-macos.sh first"
    fixture(False);fixture(True)
