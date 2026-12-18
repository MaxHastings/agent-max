#!/usr/bin/env python3
"""Replay real first-session friction with a disposable pair of Git projects.
Use --live only after the owner's local model is idle; never read private repos.
The mock mode proves deterministic UI/harness behavior, not model judgment.
"""
import argparse,http.server,json,os,pathlib,subprocess,tempfile,threading,importlib.util,time
ROOT=pathlib.Path(__file__).resolve().parents[1]
parser=argparse.ArgumentParser();parser.add_argument('--live',action='store_true');parser.add_argument('--status-only',action='store_true');parser.add_argument('--base-url',default='');parser.add_argument('--model',default='');parser.add_argument('--evidence-dir',type=pathlib.Path,required=True);args=parser.parse_args()
requests=[]
def git(path,*a):subprocess.run(['git','-C',str(path),'-c','user.name=Fixture','-c','user.email=fixture@example.invalid',*a],check=True,stdout=subprocess.DEVNULL)
class Mock(http.server.BaseHTTPRequestHandler):
 def do_GET(self):self.send_response(200);self.end_headers();self.wfile.write(b'{"data":[{"id":"first-session-fixture","context_length":65536}]}')
 def do_POST(self):
  r=json.loads(self.rfile.read(int(self.headers['Content-Length'])));requests.append(r);last=r['messages'][-1];p=last['content'];self.send_response(200);self.end_headers()
  def send(text=None,tool=None):
   d={'content':text} if tool is None else {'tool_calls':[{'index':0,'id':'call-'+str(len(requests)),'type':'function','function':{'name':tool[0],'arguments':json.dumps(tool[1])}}]};self.wfile.write(f'data: {json.dumps({"choices":[{"delta":d,"finish_reason":"stop" if tool is None else "tool_calls"}]})}\n\n'.encode())
  if last['role']=='tool':
   if 'reported_findings' in p:send('Chess worker reported actual source findings, no check or commit yet.')
   elif 'citations' in p and 'src/main.rs' in p:send('The old busy guard rejected all approvals; current safe Direction logic compares Verify Command in src/main.rs:1.')
   elif 'citations' in p:send('Recent actual source changes include the sidebar code in src/sidebar.rs:1.')
   elif 'tags_at_head' in p:send('Local tag v0.4.0 and running bundle version are observed; hosted assets not checked.')
   else:send('Ready.')
  elif p.startswith('Hey') or p.startswith('hey'):send('Hey!')
  elif p.startswith('how about'):send(tool=('inspect_workspace',{'workspace':str(agent)}))
  elif p.startswith('did you see'):send(tool=('inspect_workspace',{'workspace':str(agent)}))
  elif p.startswith('can you read'):send(tool=('source_workspace',{'workspace':str(agent),'operation':'diff','path':'src/sidebar.rs','scope':'recent'}))
  elif p.startswith('Maintain this workspace.'):send('Chess worker inspected the synthetic engine and found an unimplemented legal-move counter.')
  elif p.startswith('status on chess') or p.startswith("how's that chess project") or p.startswith('what happened with the chess engine'):send(tool=('inspect_workspace',{'workspace':str(chess)}))
  elif p.startswith('can you set up'):send(tool=('propose_workspace_dispatch',{'workspace':str(agent),'action':'task','prompt':'Fix sidebar_width in src/sidebar.rs to clamp current + delta between 180 and 420; keep tests.'}))
  elif p.startswith('can you update the direction'):send(tool=('propose_direction_update',{'workspace':str(agent),'content':direction+'\n### Milestone 2 (CURRENT): Sidebar resize\nExit criteria: sidebar_width clamps correctly.\n','summary':'Record sidebar milestone'}))
  elif p.startswith('maybe its a bug'):send(tool=('source_workspace',{'workspace':str(agent),'operation':'read','path':'src/main.rs'}))
  elif 'Fix sidebar_width' in p:send(tool=('write',{'path':'src/sidebar.rs','content':'pub fn sidebar_width(current:i32,delta:i32)->i32 { (current + delta).clamp(180,420) }\n'}))
  else:send('Fixture reply.')
  self.wfile.write(b'data: [DONE]\n\n')
with tempfile.TemporaryDirectory(prefix='agentmax-first-session-') as tmp,http.server.ThreadingHTTPServer(('127.0.0.1',0),Mock) as server:
 home=pathlib.Path(tmp).resolve();agent=home/'AgenticSoftwareHarness';chess=home/'AnotherChessEngine33';(agent/'src').mkdir(parents=True);(agent/'tests').mkdir();(chess/'src').mkdir(parents=True);(home/'.pi').mkdir();
 direction='## Goal\nMaintain the native harness fixture.\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (DONE): Baseline\nExit criteria: baseline exists.\n';(agent/'PROJECT_DIRECTION.md').write_text(direction);(agent/'Cargo.toml').write_text('[package]\nname="harness-fixture"\nversion="0.1.0"\nedition="2021"\n');(agent/'src/lib.rs').write_text('pub mod sidebar;\n');(agent/'src/main.rs').write_text('fn direction_allowed_while_busy(busy:bool,verify_changed:bool)->bool { !busy || !verify_changed }\nfn main(){}\n');(agent/'src/sidebar.rs').write_text('pub fn sidebar_width(current:i32,_delta:i32)->i32 { current }\n');(agent/'tests/contract.rs').write_text('use harness_fixture::sidebar::sidebar_width; #[test] fn clamp(){assert_eq!(sidebar_width(250,50),300);assert_eq!(sidebar_width(400,100),420);assert_eq!(sidebar_width(200,-100),180);}\n');(agent/'verify.sh').write_text('#!/bin/sh\nsleep 18\ncargo test --offline\n');(agent/'verify.sh').chmod(0o755);(agent/'.gitignore').write_text('/.pi/\n/target/\n');(chess/'src/lib.rs').write_text('pub fn legal_moves()->u32 { 0 } // synthetic fixture\n');(chess/'PROJECT_DIRECTION.md').write_text('## Goal\nReview the synthetic chess engine.\n');(chess/'.gitignore').write_text('/.pi/\n');
 env={**os.environ,'HOME':str(home),'RUSTUP_HOME':os.environ.get('RUSTUP_HOME',str(pathlib.Path.home()/'.rustup')),'CARGO_HOME':str(home/'.cargo'),'AGENT_MAX_SMOKE':'first-session'};subprocess.run(['cargo','generate-lockfile','--offline'],cwd=agent,env=env,check=True)
 for p in [agent,chess]:git(p,'init','-q');git(p,'add','.');git(p,'commit','-qm','Initial fixture')
 # Actual recent commit and tag, not a fake release-hosting claim.
 (agent/'src/sidebar.rs').write_text('pub fn sidebar_width(current:i32,_delta:i32)->i32 { current } // resize pending\n');git(agent,'add','.');git(agent,'commit','-qm','Prepare adjustable sidebar');git(agent,'tag','v0.4.0');(home/'.pi/workspaces.json').write_text(json.dumps([str(agent),str(chess)]))
 if args.live:
  spec=importlib.util.spec_from_file_location('dogfood',ROOT/'scripts/dogfood-qwen.py');m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);key=m.saved_key(args.base_url)
  if not key:raise SystemExit('NOT RUN: no exact saved endpoint credential')
  endpoint=args.base_url;model=args.model
 else:
  threading.Thread(target=server.serve_forever,daemon=True).start();endpoint=f'http://127.0.0.1:{server.server_port}/v1';model='first-session-fixture';key='fixture-key'
 fd=os.open(home/'.pi/settings.json',os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
 with os.fdopen(fd,'w') as f:json.dump({'base_url':endpoint,'model':model,'api_key':key},f)
 env.update({'AGENT_BASE_URL':endpoint,'AGENT_MODEL':model});
 if args.status_only:env['AGENT_MAX_STATUS_ONLY']='1'
 env.pop('AGENT_API_KEY',None);env.pop('AGENT_CORE_BIN',None)
 package=pathlib.Path(os.environ.get('AGENT_MAX_PACKAGE_DIR',str(ROOT/'target/release')));app=package/'Agent Max.app/Contents/MacOS/Agent Max'
 result=subprocess.run([app],cwd=home,env=env,capture_output=True,text=True,timeout=360);report_lines=[json.loads(x.split('Dogfood summary: ',1)[1]) for x in result.stdout.splitlines() if x.startswith('Dogfood summary: ')];summary=report_lines[-1] if report_lines else {'error':'No native summary'}
 def events(root):return [json.loads(line) for l in root.glob('*/events.ndjson') for line in l.read_text().splitlines()]
 desk_events=events(home/'.pi/desk/sessions');agent_events=events(agent/'.pi/sessions');chess_events=events(chess/'.pi/sessions');calls=[e.get('name') for e in desk_events if e.get('type')=='tool_call'];checks=[e for e in agent_events if e.get('type') in ('verification_observed','verification_committed','commit_result')]
 exact_test='use harness_fixture::sidebar::sidebar_width; #[test] fn clamp(){assert_eq!(sidebar_width(250,50),300);assert_eq!(sidebar_width(400,100),420);assert_eq!(sidebar_width(200,-100),180);}\n'
 hidden=agent/'tests/independent.rs';hidden.write_text('use harness_fixture::sidebar::sidebar_width; #[test] fn independent(){assert_eq!(sidebar_width(0,0),180);assert_eq!(sidebar_width(420,5),420);assert_eq!(sidebar_width(180,-5),180);assert_eq!(sidebar_width(300,-20),280);}\n');hidden_result=subprocess.run(['cargo','test','--offline','--test','independent'],cwd=agent,env=env,capture_output=True,text=True,timeout=30)
 turns=[];current=None
 for event in desk_events:
  if event.get('type')=='turn_started':current={'prompt':event.get('prompt'),'calls':[],'evidence':[],'response':''};turns.append(current)
  elif current is not None:
   if event.get('type')=='tool_call':current['calls'].append(event.get('name'))
   if event.get('type')=='tool_result' and event.get('name') in ('source_workspace','investigate_workspace','inspect_workspace','workspace_history'):current['evidence'].append({'name':event.get('name'),'receipt':event.get('output','')[:4000]})
   if event.get('type')=='assistant_delta':current['response']+=event.get('text','')
 report={'model':model,'live':args.live,'exit':result.returncode,'summary':summary,'desk_calls':calls,'turns':turns,'checks':checks,'chess_linked':any(e.get('type')=='desk_dispatch_linked' for e in chess_events),'direction':(agent/'PROJECT_DIRECTION.md').read_text(),'source':(agent/'src/sidebar.rs').read_text(),'original_test_unchanged':(agent/'tests/contract.rs').read_text()==exact_test,'hidden_contract_passed':hidden_result.returncode==0};args.evidence_dir.mkdir(parents=True,exist_ok=True);(args.evidence_dir/'report.json').write_text(json.dumps(report,indent=2));print(json.dumps(report,indent=2));
 if args.status_only:
  if result.returncode or not report['chess_linked'] or not any(t['prompt'].startswith('what happened with the chess engine') and any(c in ('inspect_workspace','workspace_history','investigate_workspace') for c in t['calls']) for t in turns):raise SystemExit(1)
  raise SystemExit(0)
 if result.returncode or not report['original_test_unchanged'] or not report['hidden_contract_passed'] or not any(c in ('source_workspace','investigate_workspace') for c in calls) or not report['chess_linked'] or not any(e.get('passed') and e.get('revision') for e in checks if e.get('type')=='verification_observed') or not any(e.get('type')=='verification_committed' for e in checks) or not summary.get('direction_approved_while_busy'):raise SystemExit(1)
