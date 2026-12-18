#!/usr/bin/env python3
"""Actual native Desk creation/approval, collision and relaunch, isolated HOME."""
import http.server,json,os,pathlib,subprocess,tempfile,threading
ROOT=pathlib.Path(__file__).resolve().parents[1]
requests=[]
class Provider(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200);self.end_headers();self.wfile.write(b'{"data":[{"id":"create-fixture","context_length":32768}]}')
    def do_POST(self):
        request=json.loads(self.rfile.read(int(self.headers['Content-Length'])));requests.append(request)
        last=request['messages'][-1];prompt=last['content']
        self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
        def send(delta,reason='stop'):
            self.wfile.write(f'data: {json.dumps({"choices":[{"delta":delta,"finish_reason":reason}]})}\n\n'.encode())
        if last['role']=='tool':
            send({'content':'Destination rejected.' if prompt.startswith('error:') else 'I can create this workspace. Say go ahead.'})
        elif prompt.startswith('Thanks, Agent Max'):
            send({'tool_calls':[{'index':0,'id':'reaction','type':'function','function':{'name':'react','arguments':json.dumps({'emoji':'❤️'})}}]},'tool_calls')
        elif prompt.startswith('Offer two alternatives'):
            calls=[{'index':i,'id':'ambiguous-'+str(i),'type':'function','function':{'name':'propose_workspace_create','arguments':json.dumps({'name':name,'direction':'## Goal\nAlternative.\n','start_build':False})}} for i,name in enumerate(['Alternative One','Alternative Two'])]
            send({'tool_calls':calls},'tool_calls')
        elif prompt.startswith('Build the next step'):
            send({'content':'Decision: What kind of language?\nEvidence: New project.\n- Interpreted (Recommended) — Small first step\n- Compiled — More setup\nRule: Start simple.'})
        else:
            name='New Language' if prompt.startswith(('I want to create','Try duplicate')) else '../escape' if prompt.startswith('Try traversal') else 'External Link'
            call={'index':0,'id':'create-'+str(len(requests)),'type':'function','function':{'name':'propose_workspace_create','arguments':json.dumps({'name':name,'direction':'## Goal\nExplore a tiny programming language.\n','start_build':True})}}
            send({'tool_calls':[call]},'tool_calls')
        self.wfile.write(b'data: [DONE]\n\n')
with tempfile.TemporaryDirectory(prefix='desk-create-smoke-') as tmp,http.server.ThreadingHTTPServer(('127.0.0.1',0),Provider) as server:
    home=pathlib.Path(tmp).resolve();(home/'Documents').mkdir();(home/'.pi').mkdir();outside=home/'outside';outside.mkdir();(outside/'keep').write_text('unchanged');(home/'Documents/External Link').symlink_to(outside,target_is_directory=True)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    env={**os.environ,'HOME':str(home),'AGENT_MODEL':'create-fixture','AGENT_API_KEY':'test','AGENT_BASE_URL':f'http://127.0.0.1:{server.server_port}/v1','AGENT_MAX_SMOKE':'create-workspace'};env.pop('AGENT_CORE_BIN',None)
    bundle=pathlib.Path(os.environ.get('AGENT_MAX_PACKAGE_DIR',str(ROOT/'target/release')))/'Agent Max.app/Contents/MacOS/Agent Max'
    subprocess.run([bundle],cwd=home,env=env,check=True,timeout=120)
    project=home/'Documents/New Language';assert (project/'.git').is_dir();assert (project/'PROJECT_DIRECTION.md').read_text()=='## Goal\nExplore a tiny programming language.\n'
    assert json.loads((home/'.pi/workspaces.json').read_text())==[str(project)]
    assert (outside/'keep').read_text()=='unchanged' and not (home/'escape').exists()
    assert not (home/'Documents/Alternative One').exists() and not (home/'Documents/Alternative Two').exists()
    assert sum(str(r['messages'][-1]['content']).startswith('Build the next step') for r in requests)==1
    assert not any(str(r['messages'][-1]['content']).startswith(('go ahead','yes')) for r in requests),'Confirmation sent to model'
    assert sum('propose_workspace_create' in str(r['messages']) for r in requests)>=4
    env['AGENT_MAX_CREATE_RESUME']='yes';subprocess.run([bundle],cwd=home,env=env,check=True,timeout=30)
    print('Desk created and registered one new Git workspace by conversational approval; no overwrite/traversal, optional Build, persistent chat and workspace verified.')
