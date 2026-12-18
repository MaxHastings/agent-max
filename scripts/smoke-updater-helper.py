#!/usr/bin/env python3
"""Isolated signed native app bundle swap/rollback smoke; no user profile or installed app touched."""
import hashlib, json, os, pathlib, plistlib, shutil, stat, subprocess, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
UPDATER = ROOT / "target/release/agent-max-updater"
FIXTURE = ROOT / "target/fixture"
subprocess.run(["rustc", str(ROOT/"scripts/updater-helper-fixture.rs"), "-o", str(FIXTURE)],check=True)
def digest(bundle):
    payload = bytearray(b"AgentMax-bundle-tree-v1\0")
    def visit(dir):
        for entry in sorted(dir.iterdir(),key=lambda x:os.fsencode(x.name)):
            md = entry.lstat()
            name = os.fsencode(str(entry.relative_to(bundle)))
            payload.extend(len(name).to_bytes(8,'big')); payload.extend(name)
            payload.extend((md.st_mode & 0o7777).to_bytes(4,'big'))
            if stat.S_ISDIR(md.st_mode):
                payload.extend(b'D'); visit(entry)
            else:
                assert stat.S_ISREG(md.st_mode)
                payload.extend(b'F'); payload.extend(md.st_size.to_bytes(8,'big'))
                payload.extend(hashlib.sha256(entry.read_bytes()).hexdigest().encode())
    visit(bundle)
    return hashlib.sha256(payload).hexdigest()

def app(parent, mode):
    path = parent / "Agent Max.app"
    mac = path/"Contents/MacOS"
    mac.mkdir(parents=True)
    for name in ["Agent Max", "agent-core"]:
        shutil.copy2(FIXTURE,mac/name)
        subprocess.run(["/usr/bin/codesign","--force","--sign","-",str(mac/name)],check=True,capture_output=True)
    # Resources store test behavior; Apple bundle code signature seals it.
    (path/"Contents/Resources").mkdir()
    (path/"Contents/Resources/mode").write_text(mode)
    (path/"Contents/Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier":"dev.maxhastings.agent-max",
        "CFBundleExecutable":"Agent Max","CFBundlePackageType":"APPL",
        "CFBundleName":"Agent Max","CFBundleShortVersionString":"1.0",
        "CFBundleVersion":"1",
    }))
    subprocess.run(["/usr/bin/codesign","--force","--sign","-",str(path)],check=True,capture_output=True)
    subprocess.run(["/usr/bin/codesign","--verify","--deep","--strict",str(path)],check=True,capture_output=True)
    return path.resolve()

def wait(path, timeout=30):
    deadline = time.monotonic()+timeout
    while time.monotonic()<deadline:
        if path.exists(): return path
        time.sleep(.05)
    raise AssertionError(f"timeout: {path}")

def case(mode, stale=False, bad_pid=False):
    with tempfile.TemporaryDirectory(prefix="agentmax-update-") as temp:
        home = pathlib.Path(temp).resolve()
        target=app(home/"target","old")
        candidate=app(home/"candidate",mode)
        profile=home/".pi/desk"; (profile/"sessions").mkdir(parents=True)
        (profile/"sessions/history.jsonl").write_text("persisted conversation\n")
        token="a"*32
        handoff=profile/"update"/token; handoff.mkdir(parents=True)
        request_file=handoff/"request.json"
        (handoff/"state.json").write_text("isolated session and draft")
        proc=subprocess.Popen([target/"Contents/MacOS/Agent Max","--approve",request_file,UPDATER],
            env={**os.environ,"HOME":str(home)},stdout=subprocess.DEVNULL,stderr=subprocess.PIPE)
        try:
            worker=int(wait(home/"worker-pid").read_text())
            target_digest=digest(target)
            payload=dict(target_bundle=str(target),candidate_bundle=str(candidate),
                old_gui_pid=(proc.pid+1 if bad_pid else proc.pid),worker_pids=[worker],
                candidate_tree_sha256=("0"*64 if stale else digest(candidate)),
                target_tree_sha256=target_digest,profile_root=str(profile),workspace_path=None,token=token)
            # Atomic publication of user-approved request.
            tmp=request_file.with_suffix(".tmp"); tmp.write_text(json.dumps(payload)); tmp.rename(request_file)
            if stale or bad_pid:
                wait(home/"rejected"); proc.wait(timeout=10)
                assert digest(target)==target_digest and not (handoff/"armed").exists()
                print("PASS stale candidate rejection" if stale else "PASS stale process identity rejection")
            else:
                wait(handoff/"armed"); proc.wait(timeout=10)
                assert (home/"checkpoint").exists()
                out=json.loads(wait(handoff/"receipt.json").read_text())
                backup=pathlib.Path(out["backup_bundle"])
                if mode=="good":
                    assert out["status"]=="installed",out
                    assert digest(target)==payload["candidate_tree_sha256"]
                    assert digest(backup)==target_digest
                    assert wait(home/"new-launched").read_text()=="good"
                    print("PASS signed candidate install, actual old worker exit, persisted Desk history, ready handshake")
                else:
                    assert out["status"]=="rolled_back",out
                    assert digest(target)==target_digest
                    assert wait(home/"rollback-launched").read_text()=="old"
                    print("PASS failed startup rollback and old bundle relaunch")
                assert (profile/"sessions/history.jsonl").read_text()=="persisted conversation\n"
        finally:
            (home/"release").touch()
            (home/"worker-exit").touch()
            if proc.poll() is None: proc.terminate(); proc.wait(timeout=5)
            time.sleep(.3)

case("good")
case("bad")
case("good",stale=True)
case("good",bad_pid=True)
