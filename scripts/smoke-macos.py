#!/usr/bin/env python3
"""Exercise the embedded UI and real Rust bridge using an isolated local provider."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target/release/gui"
requests = []
proactive_reviews = []


class Provider(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        assert self.path == "/v1/models"
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"smoke-builder","context_length":65536,"pricing":{"prompt":"0.000001","completion":"0.000002"}}]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        body["_server_port"] = self.server.server_port
        body["_authorization"] = self.headers.get("Authorization")
        requests.append(body)
        prompt = body["messages"][-1]["content"]
        if isinstance(prompt, list):
            prompt = prompt[0]["text"]
        is_long_stream = prompt == "Long streaming scroll check"
        if not is_long_stream:
            time.sleep(2 if len(requests) == 1 else 3)
        text = """Open sample.rs for [details](sample.rs#L1).

Decision: Which file should we review?
Evidence: The workspace contains sample.rs.
- sample.rs (Recommended) — Small example
- Another file — Broader review
Rule: Prefer the smallest example."""
        if body["model"] == "smoke-director":
            text = """Decision: Advance to the next milestone?
Evidence: The sample is ready.
- Advance (Recommended) — Start the next milestone
- Stay — Keep reviewing
Rule: Confirm before editing."""
        if "The project goal is not yet a roadmap" in prompt:
            text = """Decision: Which platform should the game target?
Evidence: The existing repository is a fresh game prototype.
- macOS (Recommended) — Native local iteration first
- Cross-platform — Broader distribution, more setup
Rule: Prefer early playable feedback."""
        if prompt == "Estimate this turn":
            text = "Open sample.rs for [details](sample.rs#L1). Provider usage is unavailable."
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def send_event(event):
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
            self.wfile.flush()

        if prompt.startswith("What do you think of this layout?"):
            parts=body["messages"][-1]["content"]
            assert isinstance(parts,list) and parts[1]["image_url"]["url"].startswith("data:image/png;base64,")
            assert body["model"]=="smoke-director"
            send_event({"choices":[{"delta":{"content":"Give the primary action more room. The screenshot is a good starting point."},"finish_reason":"stop"}]})
        elif prompt.startswith("Recommend beta direction"):
            assert "Observed Desk workspace status" in prompt and str(home / "beta") in prompt
            assert "Legacy polished" in (home / "beta/PROJECT_DIRECTION.md").read_text()
            call = {"index":0,"id":"desk-inspect","type":"function","function":{
                "name":"inspect_workspace","arguments":json.dumps({"workspace":str(home / "beta")})
            }}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif body["messages"][-1].get("tool_call_id") == "desk-inspect":
            evidence = json.loads(prompt)
            assert "Legacy polished" in evidence["direction"] and evidence["verification"] is None
            direction = ("## Goal\nClean up beta safely.\n## Verify Command\ncargo test\n## Milestones\n"
                         "### Milestone 1 (CURRENT): Stabilize\nExit criteria: checks pass.\n")
            call = {"index":0,"id":"desk-direction","type":"function","function":{
                "name":"propose_direction_update","arguments":json.dumps({"workspace":str(home / "beta"),"summary":"Focus on reliability","content":direction})
            }}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif prompt.startswith("Learn from beta history"):
            call={"index":0,"id":"desk-history","type":"function","function":{"name":"workspace_history","arguments":json.dumps({"workspace":str(home/"beta")})}}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif body["messages"][-1].get("tool_call_id")=="desk-history":
            story=json.loads(prompt)
            assert story["observations"]
            assert any("standing permission" in e["outcome"] for e in story["human_or_standing_decisions"])
            assert any(r["phase"]=="finished" and r["action"]=="maintain" for r in story["actual_linked_runs"])
            send_event({"choices":[{"delta":{"content":"Beta history is grounded in observed changes and review receipts."},"finish_reason":"stop"}]})
        elif prompt.startswith("Desk review ·"):
            proactive_reviews.append(prompt)
            index = len(proactive_reviews)
            target, action = ("gamma", "build") if index == 1 else ("beta", "maintain")
            call = {"index":0,"id":f"proactive-{index}","type":"function","function":{
                "name":"propose_workspace_dispatch","arguments":json.dumps({"workspace":str(home / target),"action":action})
            }}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif prompt.startswith("Dispatch beta Maintain"):
            assert "Observed Desk workspace status" in prompt and "Direction saved to PROJECT_DIRECTION.md" in prompt
            call = {"index":0,"id":"desk-dispatch","type":"function","function":{
                "name":"propose_workspace_dispatch","arguments":json.dumps({"workspace":str(home / "beta"),"action":"maintain"})
            }}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif "The operator answered the project forks" in prompt:
            roadmap = """# Project Direction
## Goal
A playable macOS game.
## Verify Command
cargo test
## Milestones
### Milestone 1 (CURRENT): Prototype
Exit criteria: A playable prototype.
### Milestone 2 (UPCOMING): Release
Exit criteria: Package and test the game.
"""
            call = {"index":0,"id":"roadmap-proposal","type":"function","function":{
                "name":"propose_task","arguments":json.dumps({"title":"Approve project direction","description":roadmap})
            }}
            send_event({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})
        elif body["messages"][-1]["role"] == "tool":
            send_event({"choices":[{"delta":{"content":"Roadmap ready for approval."},"finish_reason":"stop"}]})
        elif is_long_stream:
            # Keep this turn open long enough for WKWebView scrolling checks. No
            # usage event means the composer must stay quiet.
            for index in range(1, 61):
                send_event({"choices": [{"delta": {"content": f"scroll-delta-{index:02d} " + ("streaming transcript line\n\n" * 4)}, "finish_reason": None}]})
                time.sleep(0.12)
            send_event({"choices": [{"delta": {}, "finish_reason": "stop"}]})
        else:
            if prompt.startswith("Maintain this workspace.") and "Stabilize" in prompt:
                text = "Reviewed beta; no useful defect found."
            send_event({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]})
            if prompt != "Estimate this turn":
                send_event({"choices": [], "usage": {"prompt_tokens": 321, "completion_tokens": 80}})
        self.wfile.write(b"data: [DONE]\n\n")


with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as director_server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    threading.Thread(target=director_server.serve_forever, daemon=True).start()
    home = Path(tmp).resolve()
    work = home / "alpha"
    other = home / "beta"
    gamma = home / "gamma"
    subprocess.run(["git","init","-q",gamma], check=True)
    subprocess.run(["git","-C",str(gamma),"-c","user.name=Smoke","-c","user.email=smoke@example.invalid","commit","--allow-empty","-m","Initial game scaffold"],check=True,stdout=subprocess.DEVNULL)
    (gamma / "PROJECT_DIRECTION.md").write_text("Build a small game.\n")
    subprocess.run(["git", "init", "-q", other], check=True)
    (home / ".pi").mkdir()
    (home / ".pi/workspaces.json").write_text(json.dumps([str(other),str(gamma)]))
    (home / ".pi/presets.json").write_text(json.dumps([{
        "name": "Director", "base_url": f"http://127.0.0.1:{director_server.server_port}/v1",
        "model": "smoke-director", "api_key": "director-test-key",
    }]))
    subprocess.run(["git", "init", "-q", work], check=True)
    (work / "sample.rs").write_text("fn sample() {}\n")
    subprocess.run(["sips", "-Z", "32", ROOT / "assets/icon.png", "--out", work / "sample.png"], check=True)
    thread = work / ".pi/sessions/20260102-000000-000-1"
    thread.mkdir(parents=True)
    (thread / "events.ndjson").touch()
    beta_thread = other / ".pi/sessions/20260102-000000-000-1"
    beta_thread.mkdir(parents=True)
    (beta_thread / "events.ndjson").touch()
    internal_prompts = [
        "Build the next step for this workspace. Read PROJECT_DIRECTION.md; do not edit files.",
        "Maintain this workspace. Inspect existing code for one concrete defect.",
        "Run the auto direction loop for this workspace. Read PROJECT_DIRECTION.md.",
        "Read PROJECT_DIRECTION.md. The roadmap has no CURRENT milestone. Preserve all prior milestones.",
        "Given the same context, suggest one different next step via propose_task (only ONE call).",
        "Inspect this interrupted task read-only. Check current files first. Do not repeat them.",
        "Decisions:\n- Where should Settings live? → Modal dialog\nProceed with the next step via propose_task.",
        "Roadmap decision: Approve a milestone roadmap for this workspace? → Three stages",
        "Dig deeper on this decision without changing any files: Where should Settings live?",
        "Choose the cleanest, most reversible option for each open decision (Where?) and immediately propose the next step via propose_task.",
    ]
    expected_internal_titles = [
        "Build · next step", "Maintain · review", "Auto · direction loop",
        "Build · roadmap decision", "Suggest another step", "Recover · interrupted task",
        "Decision · follow-up", "Decision · roadmap", "Decision · dig deeper",
        "Decision · let agent decide",
    ]
    for index, prompt in enumerate(internal_prompts, 2):
        internal_thread = other / f".pi/sessions/20260101-000000-{index:03d}-1"
        # Older than the main thread: replaying the latest session stays deterministic.
        internal_thread.mkdir(parents=True)
        event = {"type": "turn_started", "turn_id": index, "prompt": prompt}
        (internal_thread / "events.ndjson").write_text(json.dumps(event) + "\n")
    pending = thread / "pending.json"
    pending.write_text(json.dumps({"title":"Recover sample", "description":"Check sample", "stage":"Started exec"}))
    roadmap = work / "PROJECT_DIRECTION.md"
    original = "## Milestones\n### Milestone 1 (CURRENT): Sample\nExit criteria: The initial sample is complete.\n### Milestone 2 (UPCOMING): Release\n### Milestone 3 (UPCOMING): Obsolete\n"
    roadmap.write_text(original)
    legacy = other / ".pi/direction.md"
    legacy.parent.mkdir(parents=True, exist_ok=True)
    legacy_original = "## Milestones\n### Milestone 1 (CURRENT): Legacy roadmap\n### Milestone 2 (UPCOMING): Legacy follow-up\n"
    legacy.write_text(legacy_original)
    env = dict(os.environ, HOME=str(home), HISTFILE="/dev/null", AGENT_MODEL="smoke-builder", AGENT_API_KEY="test",
               AGENT_BASE_URL=f"http://127.0.0.1:{server.server_port}/v1",
               AGENT_MAX_SMOKE="manual" if "--manual" in sys.argv else ("picker" if "--picker" in sys.argv else "auto"))
    env.pop("AGENT_CORE_BIN", None)
    if env.get("AGENT_MAX_SMOKE_SCREENSHOT_DIR"):
        Path(env["AGENT_MAX_SMOKE_SCREENSHOT_DIR"]).mkdir(parents=True, exist_ok=True)
    if "--bundle" in sys.argv:
        APP = Path(os.environ.get("AGENT_MAX_PACKAGE_DIR",str(APP.parent))) / "Agent Max.app/Contents/MacOS/Agent Max"
    if "--manual" in sys.argv:
        print("Select the PNG in the panel, then paste and drop one PNG each.", flush=True)
    print("Image fixture", work / "sample.png", flush=True)
    try:
        run = subprocess.run([APP], cwd=work, env=env, check=True, stdout=subprocess.PIPE, timeout=240)
        sidebar_preference = json.loads((home / ".pi/sidebar.json").read_text())
        assert sidebar_preference == {"width": 320, "collapsed": True}, sidebar_preference
        # A new process, not a web reload, must restore both parts of the layout.
        resumed_env = dict(env, AGENT_MAX_SMOKE="sidebar-persistence", AGENT_MAX_SIDEBAR_EXPECTED=json.dumps(sidebar_preference))
        resumed = subprocess.run([APP], cwd=work, env=resumed_env, check=True, stdout=subprocess.PIPE, timeout=60)
        assert b"WKWebView checks completed" in resumed.stdout, resumed.stdout
        assert b"Smoke sidebar persistence: width=320 collapsed=true" in resumed.stdout, resumed.stdout
    except (subprocess.CalledProcessError,subprocess.TimeoutExpired):
        # Only synthetic fixture data; helps distinguish real stale-evidence refusal from UI failures.
        for name in ["policy.json","review.json","decisions.ndjson","runs.ndjson","evidence.ndjson"]:
            path=home/".pi/desk"/name
            if path.is_file(): print("Fixture "+name+":",path.read_text(),flush=True)
        if (other/"PROJECT_DIRECTION.md").is_file():print("Fixture beta direction:",(other/"PROJECT_DIRECTION.md").read_text(),flush=True)
        print("Fixture proactive prompts:",proactive_reviews,flush=True)
        raise
    sidebar_titles = [
        line.removeprefix("Smoke sidebar title: ")
        for line in run.stdout.decode().splitlines()
        if line.startswith("Smoke sidebar title: ")
    ]
    assert b"WKWebView checks completed" in run.stdout, "App exited before the smoke checks finished"
    if "--bundle" not in sys.argv:
        assert b"Dock fallback" in run.stdout, run.stdout
    elif env.get("AGENT_MAX_SMOKE_NOTIFY"):
        print(run.stdout.decode())
        assert b"UserNotifications requested" in run.stdout, run.stdout
    for name in [b"alpha", b"beta"]:
        # An unfocused smoke run can also notify on the final alpha recovery Decision.
        assert run.stdout.count(b"Notification: " + name + b" Decision") >= 1, run.stdout
    assert json.loads((home / ".pi/sidebar.json").read_text()) == {"width": 320, "collapsed": True}
    assert any(request["model"] == "smoke-director" and "Inspect this interrupted task" in request["messages"][-1]["content"] for request in requests)
    assert not pending.exists()
    advanced = original.replace("CURRENT","DONE", 1).replace("UPCOMING","CURRENT", 1)
    edited = advanced.replace("Sample", "Sample polished").replace(
        "### Milestone 3 (UPCOMING): Obsolete\n", ""
    )
    assert roadmap.read_text() == edited, roadmap.read_text()
    assert legacy.read_text() == legacy_original, "legacy fallback was modified"
    assert (other / "PROJECT_DIRECTION.md").exists(), "legacy fallback was not promoted by Save"
    assert not (work / ".pi/direction.md").exists(), "drawer wrote the legacy path"
    parts = requests[0]["messages"][-1]["content"]
    assert parts[0]["text"] == "Review sample.rs"
    assert len(parts) == 4 and all(p["image_url"]["url"].startswith("data:image/png;base64,") for p in parts[1:])
    assert any(p.read_text() == "Renamed <sample>" for p in work.glob(".pi/sessions/*/title.txt"))
    # These are the actual titles rendered by the WKWebView sidebar, reported over
    # the same bridge as the smoke result. The host checks every generated flow.
    assert set(expected_internal_titles).issubset(sidebar_titles), sidebar_titles
    evidence_sets=[tuple(sorted(set(__import__("re").findall(r"Evidence #(\d+)",prompt)))) for prompt in proactive_reviews]
    assert len(proactive_reviews)>=2 and all(evidence_sets) and len(set(evidence_sets))==len(evidence_sets), proactive_reviews
    assert len(requests) == 25 + 2*(len(proactive_reviews)-2), f"Unexpected provider request count: {len(requests)}; proactive reviews: {proactive_reviews}"
    director_requests = [r for r in requests if r["model"] == "smoke-director"]
    assert director_requests and all(r["_server_port"] == director_server.server_port and r["_authorization"] == "Bearer director-test-key" for r in director_requests)
    assert all(r["_server_port"] == server.server_port and r["_authorization"] == "Bearer test" for r in requests if r["model"] == "smoke-builder")
    actual = (gamma / "PROJECT_DIRECTION.md").read_text()
    assert "## Goal\nA playable macOS game." in actual and "## Verify Command\ncargo test" in actual and "Milestone 1 (CURRENT)" in actual, actual
    discoveries = [r["messages"][-1]["content"] for r in requests if isinstance(r["messages"][-1]["content"], str) and ("The project goal is not yet a roadmap" in r["messages"][-1]["content"] or r["messages"][-1]["content"].startswith("Maintain this workspace."))]
    assert len(discoveries) == 5 and all("Repository snapshot" in p and "Worktree: dirty" in p and "Recent commits:" in p for p in discoveries), discoveries
    assert sum("Initial game scaffold" in p for p in discoveries) == 2, discoveries
    assert "Clean up beta safely." in (other / "PROJECT_DIRECTION.md").read_text()
    journal = home / ".pi/desk/evidence.ndjson"
    observed = [json.loads(line) for line in journal.read_text().splitlines()]
    assert any(e["workspace"] == str(other) and "Legacy polished" in e["snapshot"]["direction"] for e in observed), observed
    desk_logs = list((home / ".pi/desk/sessions").glob("*/events.ndjson"))
    assert len(desk_logs) == 2
    desk_events = [json.loads(line) for log in desk_logs for line in log.read_text().splitlines()]
    assert sum(e["type"] == "desk_proposal" for e in desk_events) == 5 + (len(proactive_reviews)-2)
    assert any(e["type"] == "desk_decision" and "Direction saved" in e["outcome"] for e in desk_events)
    assert any(e["type"] == "desk_decision" and "Dispatched Maintain" in e["outcome"] for e in desk_events)
    assert any("Operator-approved focus: reconnect problems" in p for p in discoveries)
    assert all(not (isinstance(r["messages"][-1]["content"],str) and r["messages"][-1]["content"].startswith("Investigate beta reconnect problems")) for r in requests)

    assert any("standing permission" in e["outcome"] and "Dispatched Maintain" in e["outcome"] for e in desk_events if e["type"] == "desk_decision")
    review_state = json.loads((home / ".pi/desk/review.json").read_text())
    assert len(review_state["attempts"]) == 1 and review_state["attempts"][0]["action"] == "maintain", review_state
    beta_events = [json.loads(line) for log in (other / ".pi/sessions").glob("*/events.ndjson") for line in log.read_text().splitlines()]
    assert len([e for e in beta_events if e["type"] == "desk_dispatch_linked"]) == 3
    action_runs=[json.loads(line) for line in (home/".pi/desk/runs.ndjson").read_text().splitlines()]
    assert sum(r["phase"]=="finished" and r["workspace"]==str(other) for r in action_runs)==3
    assert (home/".pi/desk/decisions.ndjson").is_file()
    assert all("Observed Desk workspace status" not in e["prompt"] for e in desk_events if e["type"] == "turn_started")


    assert any(request["messages"][-1]["content"] == "Long streaming scroll check" for request in requests)
    # Give exiting PTY shells time to flush their final history before cleanup.
    time.sleep(0.5)
    print("macOS smoke passed")
