#!/usr/bin/env python3
"""Real packaged native interface exercise; no real project, provider, or account data."""
import os, json, pathlib, subprocess, tempfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
bundle=pathlib.Path(os.environ.get("AGENT_MAX_PACKAGE_DIR",str(ROOT/"target/release")))/"Agent Max.app"
with tempfile.TemporaryDirectory(prefix="agentmax-interface-") as tmp:
    home=pathlib.Path(tmp).resolve()
    pi=home/".pi";pi.mkdir()
    projects=[home/("workspace-%02d"%i) for i in range(22)]
    for p in projects:
        subprocess.run(["git","init","-q",p],check=True)
    (pi/"workspaces.json").write_text(json.dumps([str(p) for p in projects]))
    active=projects[0]
    for j in range(12):(active/("file-%02d.txt"%j)).write_text("original fixture\n")
    (active/"PROJECT_DIRECTION.md").write_text("## Goal\nPreserve this fixture\n")
    subprocess.run(["git","-C",active,"add","."],check=True)
    subprocess.run(["git","-C",active,"-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm","Initial"],check=True)
    for j in range(12):(active/("file-%02d.txt"%j)).write_text("edited fixture\n")
    env={**os.environ,"HOME":str(home),"AGENT_MAX_SMOKE":"interface-native","AGENT_MODEL":"interface-fixture","AGENT_BASE_URL":"http://127.0.0.1:1/v1"}
    for key in ("AGENT_MAX_QA_BACKGROUND","AGENT_CORE_BIN","AGENT_MAX_UPDATE_TOKEN","AGENT_MAX_UPDATE_HANDOFF_PATH","AGENT_MAX_UPDATE_READY_PATH","AGENT_MAX_ROLLBACK_STATE_PATH","AGENT_API_KEY"):
        env.pop(key,None)
    command=[bundle/"Contents/MacOS/Agent Max"]
    subprocess.run(command,cwd=active,env=env,check=True,timeout=120)
    assert any(text=="Unsaved fixture draft" for key,text in json.loads((pi/"composer-drafts.json").read_text()))
    assert json.loads((pi/"sidebar.json").read_text())=={"width":320,"collapsed":False}
    subprocess.run(command,cwd=active,env={**env,"AGENT_MAX_INTERFACE_RESUME":"1"},check=True,timeout=50)
    print("Native interface, real Git review, files, direction, draft and width persistence passed.")
