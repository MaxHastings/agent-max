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


class Provider(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        assert self.path == "/v1/models"
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"smoke-builder","context_length":65536}]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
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
        event = {"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        usage = {"choices": [], "usage": {"prompt_tokens": 321}}
        self.wfile.write(f"data: {json.dumps(event)}\n\ndata: {json.dumps(usage)}\n\ndata: [DONE]\n\n".encode())


with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    home = Path(tmp).resolve()
    work = home / "alpha"
    other = home / "beta"
    subprocess.run(["git", "init", "-q", other], check=True)
    (home / ".pi").mkdir()
    (home / ".pi/workspaces.json").write_text(json.dumps([str(other)]))
    subprocess.run(["git", "init", "-q", work], check=True)
    (work / "sample.rs").write_text("fn sample() {}\n")
    subprocess.run(["sips", "-Z", "32", ROOT / "assets/icon.png", "--out", work / "sample.png"], check=True)
    thread = work / ".pi/sessions/20260101-000000-000-1"
    thread.mkdir(parents=True)
    (thread / "events.ndjson").touch()
    pending = thread / "pending.json"
    pending.write_text(json.dumps({"title":"Recover sample", "description":"Check sample", "stage":"Started exec"}))
    roadmap = work / "PROJECT_DIRECTION.md"
    original = "## Milestones\n### Milestone 1 (CURRENT): Sample\n### Milestone 2 (UPCOMING): Release\n### Milestone 3 (UPCOMING): Obsolete\n"
    roadmap.write_text(original)
    legacy = other / ".pi/direction.md"
    legacy.parent.mkdir(parents=True, exist_ok=True)
    legacy_original = "## Milestones\n### Milestone 1 (CURRENT): Legacy roadmap\n### Milestone 2 (UPCOMING): Legacy follow-up\n"
    legacy.write_text(legacy_original)
    env = dict(os.environ, HOME=str(home), HISTFILE="/dev/null", AGENT_MODEL="smoke-builder", AGENT_API_KEY="test",
               AGENT_BASE_URL=f"http://127.0.0.1:{server.server_port}/v1",
               AGENT_MAX_SMOKE="manual" if "--manual" in sys.argv else ("picker" if "--picker" in sys.argv else "auto"))
    env.pop("AGENT_CORE_BIN", None)
    if "--bundle" in sys.argv:
        APP = APP.parent / "Agent Max.app/Contents/MacOS/Agent Max"
    if "--manual" in sys.argv:
        print("Select the PNG in the panel, then paste and drop one PNG each.", flush=True)
    print("Image fixture", work / "sample.png", flush=True)
    run = subprocess.run([APP], cwd=work, env=env, check=True, stdout=subprocess.PIPE,
                         timeout=240 if env["AGENT_MAX_SMOKE"] != "auto" else 60)
    assert b"WKWebView checks completed" in run.stdout, "App exited before the smoke checks finished"
    if "--bundle" not in sys.argv:
        assert b"Dock fallback" in run.stdout, run.stdout
    elif env.get("AGENT_MAX_SMOKE_NOTIFY"):
        print(run.stdout.decode())
        assert b"UserNotifications requested" in run.stdout, run.stdout
    for name in [b"alpha", b"beta"]:
        # An unfocused smoke run can also notify on the final alpha recovery Decision.
        assert run.stdout.count(b"Notification: " + name + b" Decision") >= 1, run.stdout
    assert len(requests) == 3, "Unexpected provider request count"
    assert requests[-1]["model"] == "smoke-director"
    assert "Inspect this interrupted task" in requests[-1]["messages"][-1]["content"]
    assert not pending.exists()
    advanced = original.replace("CURRENT","DONE", 1).replace("UPCOMING","CURRENT", 1)
    edited = advanced.replace("Sample", "Sample polished").replace(
        "### Milestone 3 (UPCOMING): Obsolete\n", ""
    )
    assert roadmap.read_text() == edited, roadmap.read_text()
    assert legacy.read_text() == legacy_original, "legacy fallback was modified"
    assert (other / "PROJECT_DIRECTION.md").read_text() == legacy_original.replace("Legacy roadmap", "Legacy polished"), "legacy fallback was not promoted by Save"
    assert not (work / ".pi/direction.md").exists(), "drawer wrote the legacy path"
    parts = requests[0]["messages"][-1]["content"]
    assert parts[0]["text"] == "Review sample.rs"
    assert len(parts) == 4 and all(p["image_url"]["url"].startswith("data:image/png;base64,") for p in parts[1:])
    assert any(p.read_text() == "Renamed <sample>" for p in work.glob(".pi/sessions/*/title.txt"))
    # Give exiting PTY shells time to flush their final history before cleanup.
    time.sleep(0.5)
    print("macOS smoke passed")
