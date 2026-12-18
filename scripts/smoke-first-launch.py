#!/usr/bin/env python3
"""Launch the actual bundled entry point with no project selected and an isolated home."""
import os,pathlib,subprocess,tempfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
bundle=pathlib.Path(os.environ.get("AGENT_MAX_PACKAGE_DIR",str(ROOT/"target/release")))/"Agent Max.app"
with tempfile.TemporaryDirectory(prefix="desk-first-launch-") as temp:
    home=pathlib.Path(temp).resolve()
    env={**os.environ,"HOME":str(home),"AGENT_MODEL":"first-launch-fixture","AGENT_BASE_URL":"http://127.0.0.1:1/v1","AGENT_MAX_SMOKE":"first-launch"}
    for key in ["AGENT_CORE_BIN","AGENT_MAX_UPDATE_TOKEN","AGENT_MAX_UPDATE_HANDOFF_PATH","AGENT_MAX_UPDATE_READY_PATH","AGENT_MAX_ROLLBACK_STATE_PATH","AGENT_MAX_UPDATE_SMOKE_CANDIDATE","AGENT_MAX_UPDATE_SMOKE_FAIL"]:
        env.pop(key,None)
    output=subprocess.check_output([bundle/"Contents/MacOS/Agent Max"],cwd=home,env=env,timeout=30)
    assert b"WKWebView checks completed" in output
    assert (home/".pi/desk/sessions").is_dir()
    assert not (home/".pi/sessions").exists()
    print("Packaged first launch opens Desk, not a fake home workspace.")
