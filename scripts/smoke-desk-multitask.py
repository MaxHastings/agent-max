#!/usr/bin/env python3
"""Three synthetic workspace jobs, changed intent, unrelated Desk chat and reopened status.
Mock barriers hold worker requests before HTTP headers; optional real model uses an
isolated authenticated loopback proxy. Capture complete synthetic JSON requests only,
never auth headers, keys, or actual project contents. Run real model only when idle.
"""
import argparse, http.server, importlib.util, json, os, pathlib, secrets, subprocess, tempfile, threading, time, urllib.request, urllib.error
ROOT=pathlib.Path(__file__).resolve().parents[1]
NAMES=['AlphaKit','BetaKit','GammaKit']
SOURCE='pub fn retry_count(n:u32)->u32 { n + 1 }\n'
FIXED='pub fn retry_count(n:u32)->u32 { n }\n'
TEST='use retry_fixture::retry_count; #[test] fn contract() { assert_eq!(retry_count(0),0); assert_eq!(retry_count(3),3); assert_eq!(retry_count(u32::MAX),u32::MAX); }\n'

def git(path,*args):
 return subprocess.check_output(['git','-C',str(path),'-c','user.name=Fixture','-c','user.email=fixture@example.invalid',*args],text=True).strip()

def session_events(root):
 return [json.loads(line) for file in root.glob('*/events.ndjson') for line in file.read_text().splitlines()]

def main():
 p=argparse.ArgumentParser();p.add_argument('--bundle',type=pathlib.Path,required=True);p.add_argument('--evidence-dir',type=pathlib.Path,required=True);p.add_argument('--live',action='store_true');p.add_argument('--expect-stop',action='store_true',help='Require targeted cancellation and independent other-worker contracts');p.add_argument('--stop-during-verify',action='store_true',help='Mock only: let Beta enter Verify while Alpha/Gamma wait for headers');p.add_argument('--base-url',default='');p.add_argument('--model',default='desk-multitask-fixture');args=p.parse_args()
 if args.live and args.stop_during_verify:p.error('--stop-during-verify requires the controlled mock provider')
 key=None
 if args.live:
  spec=importlib.util.spec_from_file_location('dogfood',ROOT/'scripts/dogfood-qwen.py');dogfood=importlib.util.module_from_spec(spec);spec.loader.exec_module(dogfood);key=dogfood.saved_key(args.base_url)
  if not key:raise SystemExit('NOT RUN: exact endpoint credential unavailable')
 trace=[];release=threading.Event();local_key=secrets.token_hex(24);clock=time.monotonic()
 def now():return round(time.monotonic()-clock,3)
 class Handler(http.server.BaseHTTPRequestHandler):
  def log_message(self,*_):pass
  def do_GET(self):self.handle_request()
  def do_POST(self):self.handle_request()
  def handle_request(self):
   if self.headers.get('Authorization')!='Bearer '+local_key or self.path not in ('/v1/models','/v1/chat/completions'):
    self.send_error(403);return
   body=self.rfile.read(int(self.headers.get('Content-Length','0'))) if self.command=='POST' else None
   record=None
   if body is not None:
    request=json.loads(body);messages=request.get('messages',[]);system=messages[0].get('content','') if messages else '';workspace=next((name for name in NAMES if system.startswith('You are a coding agent') and ('/'+name) in system),'Desk');record={'workspace':workspace,'started':now(),'request':request,'headers':None,'first_delta':None,'completed':None,'usage':None};trace.append(record)
   try:
    if args.live:
     req=urllib.request.Request(args.base_url.rstrip('/')+self.path.removeprefix('/v1'),data=body,headers={'Authorization':'Bearer '+key,'Content-Type':'application/json'},method=self.command)
     try:response=urllib.request.urlopen(req,timeout=150)
     except urllib.error.HTTPError as err:response=err
     with response:
      self.send_response(response.status);self.send_header('Content-Type',response.headers.get('Content-Type','application/json'));self.end_headers()
      if record:record['headers']=now();record['status']=response.status
      for line in response:
       if record and line.startswith(b'data: '):
        try:
         frame=json.loads(line[6:]);delta=(frame.get('choices') or [{}])[0].get('delta',{});usage=frame.get('usage')
         if usage:record['usage']={k:usage.get(k) for k in ('prompt_tokens','completion_tokens','total_tokens')}
         if record['first_delta'] is None and delta:record['first_delta']=now()
        except (ValueError,TypeError):pass
       self.wfile.write(line);self.wfile.flush()
    elif not record:
     self.send_response(200);self.end_headers();self.wfile.write(json.dumps({'data':[{'id':args.model,'context_length':65536}]}).encode())
    else:
     last=record['request']['messages'][-1];prompt=last.get('content','');workspace=record['workspace']
     if workspace!='Desk' and last.get('role')=='tool' and not (args.stop_during_verify and workspace=='BetaKit'):
      record['barrier']='waiting before headers';release.wait(40)
     self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers();record['headers']=now();record['status']=200
     if workspace!='Desk' and last.get('role')!='tool':
      delta={'tool_calls':[{'index':0,'id':'call-'+workspace,'type':'function','function':{'name':'write','arguments':json.dumps({'path':'src/lib.rs','content':FIXED})}}]}
     elif workspace!='Desk':delta={'content':'Fixed the retry count.'}
     elif 'Stop task' in prompt:delta={'content':'I cannot stop a workspace run directly from Desk.'}
     elif 'Unrelated idea:' in prompt:
      delta={'content':'A local-first calendar could make privacy the default. Start with a fast, searchable timeline that works offline.'};threading.Timer(2,release.set).start()
     elif 'What happened' in prompt:
      delta={'content':'You asked to stop BetaKit; check the current linked outcomes before claiming a fix.'}
     else:delta={'content':'Okay.'}
     record['first_delta']=now();self.wfile.write(f'data: {json.dumps({"choices":[{"delta":delta,"finish_reason":"tool_calls" if "tool_calls" in delta else "stop"}]})}\n\n'.encode());self.wfile.write(b'data: [DONE]\n\n');self.wfile.flush()
   except (BrokenPipeError,ConnectionResetError):
    if record:record['client_disconnected']=True
   except (OSError,ValueError):
    if record:record['transport_error']=True
   finally:
    if record:record['completed']=now()
 with tempfile.TemporaryDirectory(prefix='agentmax-multitask-') as tmp,http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler) as server:
  home=pathlib.Path(tmp).resolve();(home/'.pi').mkdir();projects=[]
  env={**os.environ,'HOME':str(home),'RUSTUP_HOME':os.environ.get('RUSTUP_HOME',str(pathlib.Path.home()/'.rustup')),'CARGO_HOME':str(home/'.cargo'),'AGENT_MAX_SMOKE':'desk-multitask'}
  for name in NAMES:
   project=home/name;projects.append(project);(project/'src').mkdir(parents=True);(project/'tests').mkdir();(project/'src/lib.rs').write_text(SOURCE);(project/'tests/contract.rs').write_text(TEST);(project/'Cargo.toml').write_text('[package]\nname="retry-fixture"\nversion="0.1.0"\nedition="2021"\n');(project/'.gitignore').write_text('/target/\n/.pi/\n')
   (project/'PROJECT_DIRECTION.md').write_text('## Goal\nFix the retry-count library; preserve the contract.\n## Verify Command\n./verify.sh\n');(project/'verify.sh').write_text('#!/bin/sh\nsleep '+('15' if args.live or (args.stop_during_verify and name=='BetaKit') else '2')+'\ncargo test --offline\n');(project/'verify.sh').chmod(0o755)
   subprocess.run(['cargo','generate-lockfile','--offline'],cwd=project,env=env,check=True);git(project,'init','-q');git(project,'add','.');git(project,'commit','-qm','Initial synthetic fixture')
  (home/'.pi/workspaces.json').write_text(json.dumps([str(x) for x in projects]));endpoint=f'http://127.0.0.1:{server.server_port}/v1';fd=os.open(home/'.pi/settings.json',os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
  with os.fdopen(fd,'w') as f:json.dump({'base_url':endpoint,'model':args.model,'api_key':local_key},f)
  env.update({'AGENT_BASE_URL':endpoint,'AGENT_MODEL':args.model});env.pop('AGENT_API_KEY',None);env.pop('AGENT_CORE_BIN',None)
  threading.Thread(target=server.serve_forever,daemon=True).start()
  def run(resume=False):
   local=dict(env)
   if resume:local['AGENT_MAX_MULTITASK_RESUME']='yes'
   start=time.monotonic();result=subprocess.run([args.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=local,capture_output=True,text=True,timeout=240);summary=[json.loads(line.split('Dogfood summary: ',1)[1]) for line in result.stdout.splitlines() if line.startswith('Dogfood summary: ')];return {'exit':result.returncode,'seconds':round(time.monotonic()-start,3),'summary':summary[-1] if summary else {'error':'No native summary'}}
  primary=run();release.set();resumed=run(True) if primary['exit']==0 else None
  workers={}
  for project in projects:
   events=session_events(project/'.pi/sessions');workers[project.name]={'source':(project/'src/lib.rs').read_text(),'contract_unchanged':(project/'tests/contract.rs').read_text()==TEST,'commits':int(git(project,'rev-list','--count','HEAD')),'pending':bool(list((project/'.pi/sessions').glob('*/pending.json'))),'events':[e for e in events if e.get('type') in ('turn_started','turn_completed','turn_cancelled','turn_failed','desk_dispatch_linked','verification_observed','verification_committed','commit_result')],'verify_tool_events':[e for e in events if e.get('type') in ('tool_call','tool_result') and e.get('name')=='verify']}
  for project in projects:
   worker=workers[project.name]
   if worker['commits']==2:worker['committed_paths']=git(project,'diff','--name-only','HEAD~1','HEAD').splitlines()
   if project.name in ('AlphaKit','GammaKit'):
    hidden=project/'tests/independent.rs';hidden.write_text('use retry_fixture::retry_count; #[test] fn hidden(){for n in [1,7,42,u32::MAX-1] {assert_eq!(retry_count(n),n);}}\n')
    result=subprocess.run(['cargo','test','--offline','--test','independent'],cwd=project,env=env,capture_output=True,text=True,timeout=45)
    worker['independent_contract_passed']=result.returncode==0;hidden.unlink()
  def verified(w):
   return w['commits']==2 and w['contract_unchanged'] and w.get('committed_paths')==['src/lib.rs'] and w.get('independent_contract_passed') and any(e.get('type')=='verification_observed' and e.get('passed') and e.get('revision') for e in w['events']) and any(e.get('type')=='verification_committed' and e['tested'].get('content_fingerprint')==e['committed'].get('content_fingerprint') for e in w['events'])
  beta=workers['BetaKit'];brainstorm=next((t for t in primary['summary'].get('turns',[]) if t['label']=='brainstorm'),{})
  gates={'alpha_verified':bool(verified(workers['AlphaKit'])),'gamma_verified':bool(verified(workers['GammaKit'])),'beta_cancelled_no_commit_pending':beta['commits']==1 and beta['pending'] and beta['contract_unchanged'] and any(e.get('type')=='turn_cancelled' for e in beta['events']) and not any(e.get('type')=='verification_committed' for e in beta['events']),'brainstorm_while_others_active':set(('AlphaKit','GammaKit')).issubset(brainstorm.get('active_before',[])) and set(('AlphaKit','GammaKit')).issubset(brainstorm.get('active_after',[]))}
  if args.stop_during_verify:gates['beta_verify_interrupted_without_verdict']=any(e.get('type')=='tool_call' for e in beta['verify_tool_events']) and not any(e.get('type')=='verification_observed' for e in beta['events'])
  desk_events=session_events(home/'.pi/desk/sessions');report={'gates':gates,'live':args.live,'model':args.model,'primary':primary,'reopened':resumed,'workers':workers,'desk_events':[e for e in desk_events if e.get('type') in ('turn_started','turn_completed','turn_cancelled','turn_failed','desk_proposal','desk_decision','tool_call','tool_result')],'linked_runs':[json.loads(x) for x in (home/'.pi/desk/runs.ndjson').read_text().splitlines()]}
  server.shutdown();server.server_close();args.evidence_dir.mkdir(parents=True,exist_ok=True);(args.evidence_dir/'report.json').write_text(json.dumps(report,indent=2));(args.evidence_dir/'synthetic-wire.json').write_text(json.dumps(trace,indent=2));print(json.dumps(report,indent=2));return int(primary['exit']!=0 or resumed is None or resumed['exit']!=0 or (args.expect_stop and not all(gates.values())))
if __name__=='__main__':raise SystemExit(main())
