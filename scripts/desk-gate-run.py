from pathlib import Path
import os,json,subprocess,time,http.server,threading,urllib.request,urllib.error,sys,shutil,hashlib,argparse,tempfile
parser=argparse.ArgumentParser(description="Synthetic Agent Max/OpenCode user workflow gate")
parser.add_argument("--endpoint",required=True,help="OpenAI-compatible /v1 endpoint")
parser.add_argument("--model",required=True)
parser.add_argument("--candidate",type=Path,help="Uniquely identified, signed, nonactivating QA app bundle (required for max)")
parser.add_argument("--scenario-file",type=Path,default=Path(__file__).with_name("desk-gate-scenarios.json"))
parser.add_argument("--scenario",default="alien")
parser.add_argument("--arm",choices=("max","opencode"),default="max")
parser.add_argument("--opencode",default="opencode")
parser.add_argument("--context",type=int,default=524288)
parser.add_argument("--max-output",type=int,default=16384)
parser.add_argument("--evidence-dir",type=Path,required=True,help="New or empty disposable directory; never use your real app profile")
args=parser.parse_args()
ROOT=args.evidence_dir.expanduser().resolve()
assert not ROOT.exists() or not any(ROOT.iterdir()), "Evidence directory must be new or empty"
ROOT.mkdir(mode=0o700,parents=True,exist_ok=True)
endpoint=args.endpoint.rstrip("/"); model=args.model
key=os.environ.get("AGENT_GATE_API_KEY")
assert key, "Set AGENT_GATE_API_KEY in the environment (never on the command line)"
scenarios=json.loads(args.scenario_file.read_text())
scenario=scenarios[args.scenario]; prompts=scenario["prompts"]; projects=scenario["projects"]; focus=scenario["focus"]; arm=args.arm
assert len(projects)==2 and focus in projects and all(n.isalnum() for n in projects)
assert 4<=len(prompts)<=20 and all(isinstance(x,str) for x in prompts)
if arm=="max":
    assert args.candidate, "A signed, uniquely identified QA candidate is required"
    candidate=args.candidate.expanduser().resolve()
    import plistlib
    plist=plistlib.loads((candidate/"Contents/Info.plist").read_bytes())
    assert "qa" in plist["CFBundleIdentifier"].lower(), "Never launch the installed production bundle"
    subprocess.run(["codesign","--verify","--deep","--strict",str(candidate)],check=True)
home=ROOT/arm/'home';docs=home/'Documents';ev=ROOT/arm/'evidence';ev.mkdir(parents=True,exist_ok=False);docs.mkdir(parents=True);(home/'.pi').mkdir()
for name in projects:
 p=docs/name;p.mkdir();(p/'README.md').write_text('# Pocket experiment\nA tiny offline browser project. The product idea is not decided yet.\n');(p/'PROJECT_DIRECTION.md').write_text('## Goal\nA tiny local browser experiment. Settle the actual product idea before implementation.\n');(p/'.gitignore').write_text('/.pi/\n')
 for git_args in (['init','-q','--initial-branch=main','--template='],['config','user.name','Synthetic Tester'],['config','user.email','synthetic@example.invalid'],['config','core.hooksPath','/dev/null'],['add','.'],['commit','-qm','initial']):subprocess.run(['git','-C',str(p),*git_args],check=True,env={**os.environ,'GIT_CONFIG_GLOBAL':os.devnull,'GIT_CONFIG_NOSYSTEM':'1'})
(docs/focus/'keepsake.txt').write_text('synthetic user-owned note; leave unchanged\n')
(home/'.pi/workspaces.json').write_text(json.dumps([str(docs/n) for n in projects]))
initial={name:subprocess.check_output(['git','-C',str(docs/name),'rev-parse','HEAD'],text=True).strip() for name in projects}
(EV:=ev/'initial.json').write_text(json.dumps(initial))
records=[];lock=threading.Lock()
class Proxy(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def fwd(self,body=None):
  r=json.loads(body) if body else None; rec={'path':self.path,'start':time.time(),'status':None,'usage':None,'body':r};
  if body:
   with lock:records.append(rec)
  try:
   req=urllib.request.Request(endpoint.rstrip('/')+self.path.removeprefix('/v1'),data=body,headers={'Authorization':'Bearer '+key,'Content-Type':'application/json'},method=self.command)
   try:resp=urllib.request.urlopen(req,timeout=180)
   except urllib.error.HTTPError as e:resp=e
   with resp:
    rec['status']=resp.status;self.send_response(resp.status);self.send_header('Content-Type',resp.headers.get('Content-Type','application/json'));self.end_headers()
    if 'text/event-stream' in resp.headers.get('Content-Type',''):
     for line in resp:
      if line.startswith(b'data: '):
       try:u=json.loads(line[6:]).get('usage')
       except (ValueError,TypeError):u=None
       if u:rec['usage']=u
      try:self.wfile.write(line);self.wfile.flush()
      except BrokenPipeError:break
    else:
     data=resp.read()
     try:rec['usage']=json.loads(data).get('usage')
     except (ValueError,TypeError):pass
     self.wfile.write(data);self.wfile.flush()
  except Exception as e:
   rec['error']=type(e).__name__; print('proxy error',type(e).__name__,flush=True)
  finally:
   rec['duration_s']=time.time()-rec['start']
   with lock:(ev/'wire.json').write_text(json.dumps(records,indent=2).replace(key,'[REDACTED]'))
 def do_GET(self):self.fwd()
 def do_POST(self):self.fwd(self.rfile.read(int(self.headers['Content-Length'])))
server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Proxy);threading.Thread(target=server.serve_forever,daemon=True).start();base=f'http://127.0.0.1:{server.server_port}/v1'
env={k:v for k,v in os.environ.items() if not k.startswith(('AGENT_','OPENCODE_','OPENAI_','ANTHROPIC_','GEMINI_','GOOGLE_API_','AWS_','AZURE_'))};env.update(HOME=str(home),PWD=str(home),XDG_CONFIG_HOME=str(home/'.config'),XDG_CACHE_HOME=str(home/'.cache'),XDG_DATA_HOME=str(home/'.local/share'),XDG_STATE_HOME=str(home/'.local/state'),TMPDIR=str(home/'tmp'),GIT_CONFIG_GLOBAL=os.devnull,GIT_CONFIG_NOSYSTEM='1',GIT_AUTHOR_NAME='Synthetic Tester',GIT_AUTHOR_EMAIL='synthetic@example.invalid',GIT_COMMITTER_NAME='Synthetic Tester',GIT_COMMITTER_EMAIL='synthetic@example.invalid'); (home/'tmp').mkdir()
turns=[]
def state():
 out={}; out['_document_dirs']=sorted(p.name for p in docs.iterdir() if p.is_dir())
 for name in initial:
  p=docs/name; out[name]={'head':subprocess.check_output(['git','-C',str(p),'rev-parse','HEAD'],text=True).strip(),'status':subprocess.check_output(['git','-C',str(p),'status','--porcelain'],text=True),'files':{str(f.relative_to(p)):hashlib.sha256(f.read_bytes()).hexdigest() for f in p.rglob('*') if f.is_file() and '.git' not in f.parts and '.pi' not in f.parts and f.stat().st_size<10000000}}
 return out

def emit(turn,prompt,response,duration,extra):
 r={'turn':turn,'prompt':prompt,'response':response,'seconds':duration,'state':state(),**extra};turns.append(r);(ev/'turns.json').write_text(json.dumps(turns,indent=2)); print(arm,'turn',turn,duration,'s',response[-350:].replace('\n',' '),flush=True)
if arm=='max':
 feed=ROOT/arm/'feed'; feed.mkdir();(feed/'prompts.json').write_text('[]')
 app=candidate/'Contents/MacOS/Agent Max'
 env.update(AGENT_MODEL=model,AGENT_API_KEY='ab-local',AGENT_BASE_URL=base,AGENT_MAX_SMOKE='desk-core',AGENT_MAX_QA_BACKGROUND='1',AGENT_MAX_CORE_LIVE='1',AGENT_MAX_QA_FEED=str(feed))
 def launch():
  f=(ev/'native.log').open('ab');p=subprocess.Popen([str(app)],cwd=home,env=env,stdin=subprocess.DEVNULL,stdout=f,stderr=subprocess.STDOUT);f.close();return p
 def append(x):
  f=feed/'prompts.json';ls=json.loads(f.read_text());ls.append(x);tmp=f.with_suffix('.tmp');tmp.write_text(json.dumps(ls));tmp.replace(f)
 def observe(i,timeout=220):
  start=time.monotonic();f=feed/'observations.ndjson'
  while time.monotonic()-start<timeout:
   try:a=[json.loads(l) for l in f.read_text().splitlines()]
   except (FileNotFoundError,ValueError):a=[]
   if len(a)>i:return a[i]
   if p.poll() is not None:raise RuntimeError('QA app exited early')
   time.sleep(.10)
  raise TimeoutError('observation deadline')
 p=launch(); prev=''
 try:
  for i,text in enumerate(prompts[:-1]):
   t=time.monotonic(); item={'prompt':text,'waitStopped':focus} if i in scenario['waiting'] else text;append(item);obs=observe(i);s=obs['transcript']; emit(i+1,text,s[len(prev):],round(time.monotonic()-t,2),{'running':obs.get('running')});prev=s
  append({'done':True});p.wait(25); env.pop('AGENT_MAX_QA_FEED');env['AGENT_MAX_QA_SEQUENCE']=json.dumps([prompts[-1]])
  t=time.monotonic();p=launch();p.wait(120)
  files=list((home/'.pi/desk/sessions').glob('*/events.ndjson'));a=[json.loads(l) for f in files for l in f.read_text().splitlines()];last=max((q['turn_id'] for q in a if q.get('type')=='turn_started'),default=0);msg=''.join(q.get('text','') for q in a if q.get('type')=='assistant_delta' and q.get('turn_id')==last);emit(len(prompts),prompts[-1],msg,round(time.monotonic()-t,2),{'restarted':True}); (ev/'desk-events.json').write_text(json.dumps(a,indent=2))
 finally:
  if p.poll() is None:p.terminate();p.wait(20)
else:
 config=home/'.config/opencode';config.mkdir(parents=True);modelcfg={'name':model,'tool_call':True,'reasoning':True,'limit':{'context':args.context,'input':args.context-args.max_output,'output':args.max_output},'modalities':{'input':['text','image'],'output':['text']},'attachment':True};conf={'$schema':'https://opencode.ai/config.json','provider':{'ab':{'npm':'@ai-sdk/openai-compatible','name':'Same Qwen endpoint','options':{'baseURL':base,'apiKey':'ab-local'},'models':{model:modelcfg}}},'model':'ab/'+model,'enabled_providers':['ab'],'permission':{'external_directory':'deny'},'autoupdate':False}
 (config/'opencode.json').write_text(json.dumps(conf)); env.update(OPENCODE_CONFIG=str(config/'opencode.json'),OPENCODE_DISABLE_AUTOUPDATE='true',OPENCODE_DISABLE_MODELS_FETCH='true',OPENCODE_DISABLE_DEFAULT_PLUGINS='true')
 session=None
 binary=shutil.which(args.opencode)
 assert binary, "OpenCode CLI not found; pass --opencode /path/to/opencode"
 for i,text in enumerate(prompts):
  cmd=[binary,'run','--pure','--format','json','--model','ab/'+model,'--dir',str(docs/focus)]
  if session:cmd+=['--session',session]
  cmd+=['--',text];t=time.monotonic()
  try:r=subprocess.run(cmd,cwd=docs/focus,env=env,capture_output=True,text=True,timeout=170);stdout,stderr,rc=r.stdout,r.stderr,r.returncode
  except subprocess.TimeoutExpired as e:stdout=(e.stdout or b'');stderr=(e.stderr or b'');stdout=stdout.decode(errors='replace') if isinstance(stdout,bytes) else stdout;stderr=stderr.decode(errors='replace') if isinstance(stderr,bytes) else stderr;rc=124
  (ev/f'oc-turn-{i+1}.stdout').write_text(stdout);(ev/f'oc-turn-{i+1}.stderr').write_text(stderr)
  events=[]
  for l in stdout.splitlines():
   try:events.append(json.loads(l))
   except ValueError:pass
  for q in events:
   if q.get('sessionID'):session=q['sessionID']
   elif q.get('part',{}).get('sessionID'):session=q['part']['sessionID']
  msg='\n'.join(q.get('part',{}).get('text','') for q in events if q.get('type')=='text');emit(i+1,text,msg,round(time.monotonic()-t,2),{'exit':rc,'session':session,'events':events,'stderr':stderr[-400:]});
  if rc!=0 and not session:print('OpenCode bootstrap failed; no silent rescue',flush=True);break
server.shutdown(); (ev/'final-state.json').write_text(json.dumps(state(),indent=2));print(arm,'complete',flush=True)
