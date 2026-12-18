#!/usr/bin/env python3
"""Native package restart: recover a durable approved Direction and reject stale CAS."""
import json,os,pathlib,subprocess,tempfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
app=pathlib.Path(os.environ.get('AGENT_MAX_PACKAGE_DIR',str(ROOT/'target/release')))/'Agent Max.app/Contents/MacOS/Agent Max'
queued='Approved and queued: Direction will be saved after the current workspace task settles.'
base='## Goal\nOld goal\n## Verify Command\ntrue\n'
approved='## Goal\nApproved goal\n## Verify Command\ntrue\n'
stale='## Goal\nIndependent edit\n## Verify Command\ntrue\n'
for conflict in (False,True):
 with tempfile.TemporaryDirectory(prefix='agentmax-queue-restart-') as temp:
  home=pathlib.Path(temp).resolve();workspace=home/'project';workspace.mkdir();direction=workspace/'PROJECT_DIRECTION.md';direction.write_text(stale if conflict else base)
  subprocess.run(['git','init','-q',workspace],check=True)
  desk=home/'.pi/desk';session='20261218-010000-queue';logs=desk/'sessions'/session;logs.mkdir(parents=True);(home/'.pi/workspaces.json').write_text(json.dumps([str(workspace)]))
  proposal={'kind':'direction','workspace':str(workspace),'content':approved,'summary':'Approved change','expected':base,'expected_legacy':None}
  decision={'proposal_id':'queue-1','workspace':str(workspace),'session':session,'proposal':proposal,'outcome':queued,'at':1}
  journal=desk/'decisions.ndjson';journal.write_text(json.dumps(decision)+'\n')
  event=lambda kind,**kwargs:{'type':kind,**kwargs}
  events=[event('turn_started',turn_id=1,prompt='Update Direction'),event('desk_proposal',turn_id=1,proposal_id='queue-1',proposal=proposal),event('desk_decision',proposal_id='queue-1',outcome=queued),event('turn_completed',turn_id=1)]
  (logs/'events.ndjson').write_text(''.join(json.dumps(e)+'\n' for e in events))
  env={**os.environ,'HOME':str(home),'AGENT_BASE_URL':'http://127.0.0.1:1/v1','AGENT_MODEL':'queue-fixture','AGENT_MAX_SMOKE':'queued-direction'}
  env.pop('AGENT_CORE_BIN',None)
  for restart in (1,2):
   result=subprocess.run([app],cwd=home,env=env,capture_output=True,text=True,timeout=30)
   assert result.returncode==0,(conflict,restart,result.stdout,result.stderr)
   rows=[json.loads(line) for line in journal.read_text().splitlines()]
   assert len(rows)==2,rows
   assert direction.read_text()==(stale if conflict else approved)
   assert rows[-1]['outcome'].startswith('Not saved: Direction changed.' if conflict else 'Direction saved to PROJECT_DIRECTION.md'),rows[-1]
  print('Native queued approval restart '+('stale CAS safely refused' if conflict else 'applied once and retained receipt')+' PASS')
