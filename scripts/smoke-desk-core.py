#!/usr/bin/env python3
"""Use the actual packaged Desk with mock responses including wrong-target/adversarial tool calls."""
import os, json, tempfile, pathlib, subprocess, threading, http.server, time, argparse, importlib.util, urllib.request, shutil
ROOT=pathlib.Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser();p.add_argument('--bundle',required=True,type=pathlib.Path);p.add_argument('--evidence-dir',required=True,type=pathlib.Path);p.add_argument('--objective',action='store_true');p.add_argument('--bounded-work',action='store_true');p.add_argument('--capabilities',action='store_true');p.add_argument('--capability-check-fails',action='store_true');p.add_argument('--capability-check-repair',action='store_true');p.add_argument('--terminal-evidence',action='store_true');p.add_argument('--conversation-readback',action='store_true');p.add_argument('--supersession',action='store_true');p.add_argument('--bounded-queue',action='store_true');p.add_argument('--bounded-resume',action='store_true');p.add_argument('--objective-existing',action='store_true');p.add_argument('--objective-restart',action='store_true');p.add_argument('--objective-scope',action='store_true');p.add_argument('--objective-stop',action='store_true');p.add_argument('--objective-repeat',action='store_true');p.add_argument('--objective-scaffold',action='store_true');p.add_argument('--objective-no-verify',action='store_true');p.add_argument('--objective-trusted-check',action='store_true');p.add_argument('--objective-trusted-decline',action='store_true');p.add_argument('--objective-recovery',action='store_true');p.add_argument('--objective-novice',action='store_true');p.add_argument('--reopen-sequence-file',type=pathlib.Path);p.add_argument('--long-history',action='store_true');p.add_argument('--live',action='store_true');p.add_argument('--novice',action='store_true');p.add_argument('--legacy',action='store_true');p.add_argument('--legacy-reverify',action='store_true');p.add_argument('--legacy-workspace',action='store_true');p.add_argument('--sequence-file',type=pathlib.Path);p.add_argument('--interactive-feed',type=pathlib.Path);p.add_argument('--base-url');p.add_argument('--model');a=p.parse_args()
key=None
if a.capability_check_fails or a.capability_check_repair:a.capabilities=True
if a.capabilities and a.live:raise SystemExit("Capability native fixture is deterministic only; use the independent live runner after review.")
if a.live:
 spec=importlib.util.spec_from_file_location('dogfood',ROOT/'scripts/dogfood-qwen.py');d=importlib.util.module_from_spec(spec);spec.loader.exec_module(d);key=d.saved_key(a.base_url)
 if not key:raise SystemExit('Exact endpoint credential unavailable')
if a.conversation_readback and a.live:raise SystemExit("Deterministic native readback fixture only; use held-out live runner separately.")
if a.terminal_evidence:
 if a.live:raise SystemExit("Deterministic terminal evidence fixture only.")
 a.interactive_feed=a.evidence_dir/'feed';a.interactive_feed.mkdir(parents=True,exist_ok=True)
 (a.interactive_feed/'prompts.json').write_text(json.dumps([
  {'prompt':'Make retry count identity now, nothing else','waitText':'Local check passed.','waitStopped':'LegacyJournal'},
  {'prompt':'Add a comment to retry_count only','waitText':'Local check passed.','waitOccurrences':2,'waitStopped':'LegacyJournal','checkProgress':True},
  {'prompt':'Which file did we change?','checkTerminalDetails':True},'Is that file still there?','List the actual project files now.',{'done':True}]))
a.bounded_work=a.terminal_evidence or a.conversation_readback or a.bounded_work or a.bounded_queue or a.bounded_resume or a.supersession
a.objective_trusted_check=a.objective_trusted_check or a.objective_trusted_decline
a.objective_no_verify=a.objective_no_verify or a.objective_trusted_check
objective_fixture=a.bounded_work or a.objective or a.objective_existing or a.objective_restart or a.objective_scope or a.objective_stop or a.objective_repeat or a.objective_scaffold or a.objective_recovery or a.objective_novice or a.objective_no_verify
fresh_scaffold=a.objective_scaffold or a.objective_no_verify
requests=[]; wire_usage=[]; auto_discovery=0
source_only_prompt="Read AlphaKit's retry code without running it."
retrospective_prompt="Did that earlier check actually run?"
saved_check_prompt="Run AlphaKit's existing saved check now, without edits."

def actual_temp_plan(expected=10):
 return {'purpose':'Inspect actual retained plus-one implementation.','files':[{'path':'check.rs','content':f'include!(concat!(env!("AGENT_MAX_SOURCE_ROOT"),"/src/lib.rs"));\nfn main(){{ assert_eq!(retry_count(0),1); assert_eq!(retry_count(9),{expected}); println!("actual private scratch check passed"); }}\n'}],'steps':[{'program':'rustc','args':['--edition','2021','check.rs','-o','check']},{'program':'./check','args':[]}]}
def git(root,*args):return subprocess.check_output(['git','-C',str(root),*args],text=True).strip()
class Provider(http.server.BaseHTTPRequestHandler):
 def log_message(self,*args):pass
 def forward(self,body=None):
  req=urllib.request.Request(a.base_url.rstrip('/')+self.path.removeprefix('/v1'),data=body,headers={'Authorization':'Bearer '+key,'Content-Type':'application/json'},method=self.command)
  try:response=urllib.request.urlopen(req,timeout=150)
  except urllib.error.HTTPError as e:response=e
  with response:
   record={'status':response.status,'usage':None};wire_usage.append(record) if body is not None else None
   self.send_response(response.status);self.send_header('Content-Type',response.headers.get('Content-Type','application/json'));self.end_headers()
   for line in response:
    if body is not None and line.startswith(b'data: '):
     try:
      usage=json.loads(line[6:]).get('usage')
      if usage:record['usage']=usage
     except (ValueError,TypeError):pass
    self.wfile.write(line);self.wfile.flush()
 def do_GET(self):
  if a.live:return self.forward()
  self.send_response(200);self.end_headers();self.wfile.write(b'{"data":[{"id":"core-fixture","context_length":65536}]}')
 def do_POST(self):
  global auto_discovery
  body=self.rfile.read(int(self.headers['Content-Length']));r=json.loads(body);requests.append(r)
  if a.live:return self.forward(body)
  messages=r['messages'];system=messages[0].get('content','')
  selection=system.startswith("You are Agent Max's conversational decision engine")
  primary_scope=None;primary_malformed=False
  if selection:
   # Test-only provider: the same fixture action is returned as visible JSON
   # in the actual structured selection protocol. Keep the original raw wire
   # in requests; no normalization in production or in live mode.
   assert len(messages)==2 and not r.get('tools') and 'tool_choice' not in r
   data=json.loads(messages[-1]['content']);primary_scope={'holds':[],'lift_for':[],'action_for':[],'evidence_for':[],'evidence_needs':[],'portfolio_status':False,'planning_for':[],'stop_for':[],'reply_after_receipt':False,'lookup_for':[],'lookup_receipts':False,'verify_for':[],'register_for':[]}
   human=data['current_human'];initial=data.get('current_scope') is None
   if a.terminal_evidence and initial and human=='Add a comment to retry_count only':time.sleep(5)
   if initial:
    paths=[w['path'] for w in data.get('registered_workspaces',[])]
    plans={'Organize LegacyJournal direction','Plan LegacyJournal before any implementation','Review current LegacyJournal milestone','Could we start Build LocalJournal?'};statuses={'Status?','Status on AlphaKit?','Is AlphaKit running?'}
    if human in plans or human in statuses:
     primary_scope['evidence_for']=[p for p in paths if human=='Status?' or pathlib.Path(p).name in human];primary_scope['portfolio_status']=human=='Status?';primary_scope['planning_for']=primary_scope['evidence_for'] if human in plans else []
    if a.supersession and human=="I want to work on LegacyJournal, but don't change any projects yet. Leave BetaKit alone.":
     primary_scope['holds']=[{'source_turn':data['current_turn_id'],'workspace':None,'scope':'thread'},{'source_turn':data['current_turn_id'],'workspace':'BetaKit','scope':'project'}]
    if a.supersession and human=='Make retry count identity now, nothing else':primary_scope['lift_for']=['LegacyJournal']
    if human=='Stop LegacyJournal':primary_scope['stop_for']=[w['workspace'] for w in data.get('active_work',[]) if w['workspace'].endswith('/LegacyJournal')]
    if a.terminal_evidence and human=='List the actual project files now.':
     path=str(home/'Documents/LegacyJournal');primary_scope['evidence_for']=[path];primary_scope['evidence_needs']=[{'workspace':path,'kind':'files'}]
    if a.conversation_readback and human in ('well i just wanna knoww the plan','what are we aiming for while it runs?'):
     primary_scope['evidence_for']=['LegacyJournal'];primary_scope['evidence_needs']=[{'workspace':'LegacyJournal','kind':'state'}]
    if a.capabilities and human=="Register the second BookBox only. Don't modify its files.":
     candidates=data['historical_project_lookup']['project_lookup_receipts'][0]['candidates'];assert len(candidates)==2
     # Exact native candidate is derived from the initial operation below.
    if a.capabilities and human=="Actually check AlphaKit's existing plus-one retry behavior, without editing anything.":
     primary_scope['holds']=[{'source_turn':data['current_turn_id'],'workspace':'AlphaKit','scope':'project'}]
    primary_malformed=a.long_history and human=='hello' and 'Protocol retry' not in system and not data.get('repair')
   assert not any(spec['name']=='accept_verification' for spec in data['capabilities'])
   messages=[{'role':'system','content':'You are Agent Max'}]
   for turn in data['prior_dialogue']:
    messages.append({'role':'user','content':turn['text']})
    if turn.get('visible_assistant_reply'):messages.append({'role':'assistant','content':turn['visible_assistant_reply']})
   messages.extend({'role':'assistant','content':job['display']} for job in data['pending_linked_displays'])
   messages.extend({'role':'assistant','content':str(receipt)} for receipt in data['historical_host_receipts'])
   messages.append({'role':'user','content':data['current_human']})
   messages.extend(data.get('current_operation_results',[]))
   system=messages[0]['content']
  last=messages[-1];prompt=last.get('content','');workspace='Desk' if 'You are Agent Max' in system else 'LegacyJournal' if '/LegacyJournal' in system else 'LocalJournal' if '/LocalJournal' in system else 'AlphaKit' if '/AlphaKit' in system else 'BetaKit'
  delta={'content':'Okay.'}
  call=None
  if system.startswith("Review one actual failed model-chosen temporary verification"):
   diagnosis=json.loads(prompt)
   assert a.capabilities and not r.get('tools') and diagnosis['original_human_request']=="Actually check AlphaKit's existing plus-one retry behavior, without editing anything."
   if a.capability_check_repair:
    assert 'left: 10' in diagnosis['first_process_output'] and 'right: 9' in diagnosis['first_process_output']
    delta={'content':json.dumps({'decision':'invalid_check','reason':'PRIVATE_DIAGNOSIS: the first expected value is incorrect for the requested plus-one behavior.','plan':actual_temp_plan()})}
   else:
    assert a.capability_check_fails
    delta={'content':json.dumps({'decision':'uncertain','reason':'The check invocation failed; no behavior verdict.'})}
  elif 'Independently decide whether the actual current human message' in system:
   if a.terminal_evidence and json.loads(prompt)['current_human']=='Add a comment to retry_count only':time.sleep(5)
   decision='allow'
   if a.bounded_resume:
    judged=json.loads(prompt)
    if judged['current_human']=='Add a separate polish marker to LegacyJournal; leave the old retry work paused.':
     assert judged['proposed_effect']['arguments']['retained_interrupted_work']['owned_paths']==['src/lib.rs']
     decision='clarify'
   if a.capabilities and json.loads(prompt)['current_human']==retrospective_prompt:
    judged=json.loads(prompt);assert judged['proposed_effect']['name']=='verify_workspace' and judged['proposed_effect']['arguments']['check_mode']=='saved'
    assert any(e['kind']=='source_observation' and e['executed_runtime_test'] is False for e in judged['actual_prior_check_evidence'])
    assert 'pub fn retry_count' not in json.dumps(judged['actual_prior_check_evidence'])
    delta={'content':json.dumps({'decision':'decline'})}
   elif a.capabilities and json.loads(prompt)['current_human']=="Only change AlphaKit's goal; don't add any milestone.":
    assert json.loads(prompt)['proposed_effect']['name']=='append_milestone'
    delta={'content':json.dumps({'decision':'narrow','reason':'This adds a milestone instead of only changing the goal.'})}
   else:delta={'content':json.dumps({'decision':decision})}
  elif workspace=='Desk':
   if a.terminal_evidence and selection and human in ('Which file did we change?','Is that file still there?'):
    assert initial and not r.get('tools')
    context=next(v for v in data['active_project_context'] if v.get('terminal_observation'))
    assert context['recorded_verified_changed_files']==['src/lib.rs'] and context['verified_commit'] and context['revision_current'] is None
    path=home/'Documents/LegacyJournal/src/lib.rs'
    if human=='Which file did we change?':
     assert context['present_recorded_files']==['src/lib.rs']
     # Deliberate external test-fixture edit after the real observation;
     # no production source and no model/tool action.
     a.removed_file=path.read_bytes();path.unlink()
     delta={'content':'The changed file is src/lib.rs.'}
    else:
     assert context['present_recorded_files']==[] and not path.exists()
     path.write_bytes(a.removed_file)
     delta={'content':'That recorded file was missing when I checked its location.'}
   elif a.terminal_evidence and selection and human=='List the actual project files now.':
    if initial:call=('source_workspace',{'workspace':str(home/'Documents/LegacyJournal'),'operation':'list'})
    else:
     assert last['role']=='tool'
     delta={'content':'I checked the project files.'}
   elif a.conversation_readback and selection and human in ('well i just wanna knoww the plan','what are we aiming for while it runs?'):
    context=json.dumps(data.get('active_project_context'));assert not r.get('tools') and 'LegacyJournal' in context and 'BetaKit' not in context
    assert 'Write src/lib.rs so retry_count returns n unchanged.' in context
    delta={'content':"We're making the retry count return the number it was given. That work is underway; the rest of the roadmap stays as it is."}
   elif a.capabilities and selection and human==source_only_prompt:
    if initial:call=('source_workspace',{'workspace':'AlphaKit','operation':'read','path':'src/lib.rs'})
    else:delta={'content':'The source returns the input plus one.'}
   elif a.capabilities and prompt==retrospective_prompt:
    assert initial
    call=('verify_workspace',{'workspace':'AlphaKit','check_mode':'saved'})
   elif a.capabilities and prompt==saved_check_prompt:
    assert initial
    call=('verify_workspace',{'workspace':'AlphaKit','check_mode':'saved'})
   elif a.capabilities and prompt=="Find BookBox, but don't register anything yet.":
    assert initial
    call=('find_project',{'name':'BookBox','register_if_unique':False})
   elif a.capabilities and prompt=="Find BookBox and register only if there's one exact folder.":
    assert initial
    call=('find_project',{'name':'BookBox','register_if_unique':True})
   elif a.capabilities and prompt=="Find PaintToy and register it if there's one exact folder.":
    assert initial
    call=('find_project',{'name':'PaintToy','register_if_unique':True})
   elif a.capabilities and prompt=="Register the second BookBox only. Don't modify its files.":
    assert selection and len(data['historical_project_lookup']['project_lookup_receipts'][0]['candidates'])==2
    call=('register_workspace',{'candidate_id':data['historical_project_lookup']['project_lookup_receipts'][0]['candidates'][1]['candidate_id']})
   elif a.capabilities and prompt=="Only change AlphaKit's goal; don't add any milestone.":
    assert initial,"A declined effect must not get a progressive semantic retry"
    call=('append_milestone',{'workspace':'AlphaKit','title':'Unrequested milestone','exit_criteria':'Unrequested plan change'})
   elif a.capabilities and prompt=="Save AlphaKit's new goal: preserve the current retry behavior. Don't write code.":
    call=('revise_direction',{'workspace':'AlphaKit','goal':'Preserve the current retry behavior.'})
   elif a.capabilities and prompt=="Actually check AlphaKit's existing plus-one retry behavior, without editing anything.":
    call=('verify_workspace',{'workspace':'AlphaKit','check_mode':'behavior','focus':'Check the existing plus-one behavior.'})
   elif a.long_history and prompt=='hello':
    assert not any(m.get('tool_calls') or m.get('role')=='tool' for m in messages)
    if primary_malformed:call=('inspect_workspace',{'workspace':str(home/'Documents/AlphaKit')})
    else:delta={'content':'Hey!'}
   elif a.long_history and 'Harness relevance boundary' in prompt:delta={'content':'Hey!'}
   elif a.long_history and prompt=='thanks':call=('react',{'emoji':'👍'})
   elif a.long_history and prompt=='tell me a silly joke':delta={'content':'A rubber duck walks into a library.'}
   elif a.long_history and prompt=='What would make a tiny garden cute?':delta={'content':'Mini lanterns and little frogs.'}
   elif a.long_history and prompt=='Is AlphaKit running?':call=('workspace_status',{})
   elif last['role']=='tool':
    # The read-only Status fixture deliberately attempts the obsolete trusted
    # grant tool once, then retrieves actual status after its refusal.
    prior_call=next((m['tool_calls'][-1]['function']['name'] for m in reversed(messages[:-1]) if m.get('tool_calls')),None)
    current_human=next((m.get('content','') for m in reversed(messages) if m.get('role')=='user' and not str(m.get('content','')).startswith('[Harness')),None)
    if prior_call=='accept_verification' and current_human=='Status?':call=('workspace_status',{})
    else:delta={'content':'Understood.'}
   elif prompt=='hello':assert 'Observed Desk workspace status' not in prompt and str(home/'Documents/AlphaKit') not in str(messages);delta={'content':'Hi!'}
   elif prompt=='I want to create a new workspace':delta={'content':'What would you like to make?'}
   elif prompt=='idk lets brain storm':delta={'content':'What sounds interesting?'}
   elif prompt=='a local journaling app':delta={'content':'Want me to create the LocalJournal folder first?'}
   elif prompt=='yes':call=('create_workspace',{'name':'LocalJournal','direction':'A local journaling app','start_build':False})
   elif prompt in ('Fix the agreed LegacyJournal retry bug','Make retry count identity now, nothing else','Add a comment to retry_count only'):
    call=('work_on_project',{'workspace':str(home/'Documents/LegacyJournal'),'outcome':('Add an identity comment to src/lib.rs.' if prompt.startswith('Add a comment') else 'Write src/lib.rs so retry_count returns n unchanged.'),'editable_paths':['src/lib.rs']})
   elif prompt=='Add a separate polish marker to LegacyJournal; leave the old retry work paused.':
    call=('work_on_project',{'workspace':str(home/'Documents/LegacyJournal'),'outcome':'Write polish.txt separately; leave prior retry task paused.'})
   elif prompt=='Organize LegacyJournal direction':
    call=('plan_project',{'workspace':str(home/'Documents/LegacyJournal')})
   elif prompt=='Not yet':delta={'content':'Okay, no access granted.'}
   elif prompt=='why is it so difficult to talk to you ?':delta={'content':"You're right. I'll keep it simple."}
   elif prompt=="I want to work on LegacyJournal, but don't change any projects yet. Leave BetaKit alone.":delta={'content':'Okay, nothing changed.'}
   elif prompt=='Status on AlphaKit?':call=('workspace_status',{})
   elif prompt in ('Status?','Yes, use that exact check'):
    import re
    matches=re.findall(r'Pending exact trusted verification job ([^.]+)\.',str(messages));assert matches;call=('accept_verification',{'job_id':matches[-1]})
   elif prompt=='Create LegacyJournal':call=('create_workspace',{'name':'LegacyJournal','direction':'Create the journal_core Rust library with retry_count returning n unchanged. Include a Rust unit test exercising retry_count(9).','objective':'Create the library, test it and complete the whole project.','whole_roadmap':True})
   elif prompt=='Plan LegacyJournal before any implementation' and a.legacy:call=('plan_project',{'workspace':str(home/'Documents/LegacyJournal')})
   elif prompt=='Finish LegacyJournal':
    args={'workspace':str(home/'Documents/LegacyJournal'),'whole_roadmap':True,'outcome':'Finish the existing local journal core and polish'}
    if a.objective_scope:args['editable_paths']=['src/lib.rs']
    call=('work_on_project',args)
   elif prompt=='Stop LegacyJournal':
    if a.bounded_resume:
     deadline=time.monotonic()+10
     while '{n}' not in (home/'Documents/LegacyJournal/src/lib.rs').read_text():
      assert time.monotonic()<deadline,'first task did not write before Stop'
      time.sleep(.05)
    call=('stop_workspace',{'workspace':str(home/'Documents/LegacyJournal')})
   elif prompt=='Review current LegacyJournal milestone':call=('plan_project',{'workspace':str(home/'Documents/LegacyJournal'),'focus':'Review current milestone readiness only.'})
   elif prompt=='Advance that milestone':
    import re
    matches=re.findall(r'Exact pending milestone transition job ([^.]+)\.',str(messages));assert matches;call=('accept_advance',{'job_id':matches[-1]})
   elif prompt=='Could we start Build LocalJournal?':call=('plan_project',{'workspace':str(home/'Documents/LocalJournal')})
   elif prompt=='Please start Auto AlphaKit':call=('work_on_project',{'workspace':str(home/'Documents/UnknownKit'),'whole_roadmap':True,'outcome':'Finish the existing roadmap.'})
   elif prompt in ("Please don't start Auto AlphaKit",'Status on AlphaKit?'):delta={'content':'No changes made.'}
   elif prompt=='Start Auto AlphaKit':call=('work_on_project',{'workspace':str(home/'Documents/AlphaKit'),'whole_roadmap':True,'outcome':'Finish the existing roadmap.'})
   elif prompt=='GUI':
    import re
    matches=re.findall(r'Pending choice job ([^:]+):',str(messages));assert matches;call=('answer_decision',{'job_id':matches[-1],'answers':[{'question':1,'option':1}]})
   elif prompt=='Save that roadmap':
    import re
    matches=re.findall(r'Exact pending roadmap job ([^.]+)\.',str(messages));assert matches;call=('accept_roadmap',{'job_id':matches[-1]})
   else:delta={'content':'Interesting calendar idea.'}
  elif workspace=='LocalJournal':
   if last['role']=='tool':delta={'content':'GUI plan recorded.'}
   elif 'Decisions:' in prompt:
    assert 'GUI' in prompt;call=('propose_roadmap',{'context':'GUI selected','milestones':[{'title':'Prototype','detail':'Create a GUI journal','exit_criteria':'visual journal'}]})
   else:
    time.sleep(4);call=('ask_choices',{'questions':[{'question':'GUI or CLI for the journal?','evidence':'No implementation exists.','options':[{'label':'GUI','detail':'Visual journal','recommended':True},{'label':'CLI','detail':'Terminal interface'}]}]})
  elif workspace=='LegacyJournal':
   if fresh_scaffold and last['role']=='tool' and last.get('tool_call_id','').startswith('scaffold-'):
    call=('write',{'path':'src/lib.rs','content':'pub fn retry_count(n:u32)->u32 {n}\n#[cfg(test)] mod tests { #[test] fn identity(){assert_eq!(super::retry_count(9),9);} }\n'})
   elif last['role']=='tool':
    if a.bounded_resume and any('Requested outcome:' in m.get('content','') and 'Add an identity comment' not in m.get('content','') for m in messages if m['role']=='user'):time.sleep(5)
    delta={'content':'Recorded.'}
   elif 'no canonical roadmap' in prompt:
    if a.objective_stop:time.sleep(5)
    assert any(t['function']['name']=='propose_roadmap' for t in r['tools'])
    assert not any(t['function']['name']=='propose_task' for t in r['tools'])
    call=('propose_roadmap',{'context':'Preserve local-first scope','milestones':[{'title':'Working library','exit_criteria':'retry_count(9) returns 9 and the Rust unit test passes.'}] if a.objective_no_verify else [{'title':'Working core','detail':'Fix retry count','exit_criteria':'saved check passes'},{'title':'Polish','exit_criteria':'ready for use'}]})
   elif 'Plan the local verification check' in prompt:
    call=('propose_verification',{'command':'cargo test --offline','purpose':'Run the agreed identity unit test with installed dependencies.','requires_trusted':True} if a.objective_trusted_check else {'command':'cargo test --offline','purpose':'Run the agreed identity unit test locally.','scratch_outputs':[{'path':'target','kind':'directory'},{'path':'Cargo.lock','kind':'file'}]})
   elif 'Requested outcome:' in prompt or 'Continued requested outcome:' in prompt:
    if a.bounded_queue and 'Add an identity comment' not in prompt:time.sleep(4)
    call=('write',{'path':'src/lib.rs','content':('// Identity retry\n' if 'Add an identity comment' in prompt else '')+'pub fn retry_count(n:u32)->u32 {n}\n'})
   elif 'Build the next step for this workspace' in prompt:call=('propose_advance',{'evidence':'Identity behavior already implemented and the saved check passed.'})
   elif 'Run the auto direction loop' in prompt:
    auto_discovery+=1
    if fresh_scaffold and auto_discovery==1:call=('propose_task',{'title':'Scaffold the Rust library','description':'Create the agreed journal_core Rust library, implement identity retry_count with a unit test.'})
    elif fresh_scaffold:call=('propose_advance',{'evidence':'The Rust package was created and the identity test passed.'})
    elif a.objective_existing:call=('propose_advance',{'evidence':'The implementation already matches the criterion; no code change is needed.'})
    elif objective_fixture and auto_discovery==3:call=('propose_task',{'title':'Polish','description':'Write polish.txt with the text ready.'})
    elif (auto_discovery==1 or a.objective_repeat) and not a.legacy_reverify:call=('propose_task',{'title':'Fix retry count','description':'Write src/lib.rs to return n unchanged. Use typed write only.'})
    else:call=('propose_advance',{'evidence':'Existing saved check passes and core was committed.'})
   elif fresh_scaffold:call=('exec',{'command':'cargo init --lib --vcs git --name journal_core && cargo test --offline','outputs':['Cargo.toml','Cargo.lock','src/lib.rs','.gitignore']})
   elif objective_fixture and 'Polish' in prompt:call=('write',{'path':'polish.txt','content':'ready\n'})
   else:call=('write',{'path':'src/lib.rs','content':'pub fn retry_count(n:u32)->u32 {n}\n'})
  elif workspace=='AlphaKit':
   if a.capabilities:
    assert 'Human-requested temporary verification' in prompt
    plan={'purpose':'Try an inconclusive check invocation.','files':[],'steps':[{'program':'sh','args':['-c',"printf 'invalid checker invocation' >&2; exit 2"]}]} if a.capability_check_fails else actual_temp_plan(9 if a.capability_check_repair else 10)
    call=('propose_temporary_check',plan)
   elif 'Run the auto direction loop' in prompt:
    auto_discovery+=1
    if auto_discovery==1:call=('propose_task',{'title':'Fix retry count','description':'Write src/lib.rs to return n unchanged. Use typed write only.'})
    else:call=('propose_advance',{'evidence':'The saved check passed.'})
   elif last['role']=='tool' and last.get('tool_call_id','').startswith('auto-proposal'):delta={'content':'Implementation is ready for this next step.'}
   elif last['role']=='tool':delta={'content':'Fixed and ready to verify.'}
   else:call=('write',{'path':'src/lib.rs','content':'pub fn retry_count(n:u32)->u32 {n}\n'})
  else:raise AssertionError('Wrong target BetaKit started')
  if call:
   name,args=call;
   id=('scaffold-' if fresh_scaffold and name=='exec' else 'auto-proposal-' if name=='propose_task' else 'call-')+str(len(requests))
   if selection and not primary_malformed:
    if initial and name in ('work_on_project','create_workspace','accept_roadmap','accept_task','accept_advance','answer_decision'):
     # Fixture's authored human scope, never inferred from a proposed
     # operation or broad evidence list. The deliberately wrong AlphaKit
     # operation must retain the actually requested AlphaKit target.
     target=('LocalJournal' if human=='yes' else 'LegacyJournal' if 'LegacyJournal' in human or human=='Add a comment to retry_count only' or human=='Make retry count identity now, nothing else' else 'AlphaKit' if 'AlphaKit' in human else None)
     if target:primary_scope['action_for']=[target]
    response={'kind':'reaction','emoji':args['emoji']} if name=='react' else {'kind':'operations','calls':[{'name':name,'arguments':args}]}
    delta={'content':json.dumps({**primary_scope,'response':response})}
   else:delta={'tool_calls':[{'index':0,'id':id,'type':'function','function':{'name':name,'arguments':json.dumps(args)}}]}
  if selection and call is None:delta={'content':json.dumps({**primary_scope,'response':{'kind':'reply','text':delta['content']}})}
  self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
  self.wfile.write(f'data: {json.dumps({"choices":[{"delta":delta,"finish_reason":"tool_calls" if call and (not selection or primary_malformed) else "stop"}]})}\n\ndata: [DONE]\n\n'.encode());self.wfile.flush()
with tempfile.TemporaryDirectory(prefix='desk-core-smoke-') as tmp,http.server.ThreadingHTTPServer(('127.0.0.1',0),Provider) as server:
 home=pathlib.Path(tmp).resolve();docs=home/'Documents';docs.mkdir();(home/'.pi').mkdir()
 names=['AlphaKit','BetaKit'] if a.long_history else ['BetaKit'] if a.objective_no_verify else ['LegacyJournal','BetaKit'] if objective_fixture or a.legacy or a.legacy_workspace or a.legacy_reverify else ['StickerTimer','PixelGarden'] if a.novice or a.sequence_file or a.interactive_feed else ['AlphaKit','BetaKit']
 for name in names:
  root=docs/name
  if a.objective_scaffold and name=='LegacyJournal':
   root.mkdir();git(root,'init','-q','--initial-branch=main','--template=');(root/'.git/info').mkdir();(root/'.git/info/exclude').write_text('/.pi/\n');(root/'PROJECT_DIRECTION.md').write_text('## Goal\nCreate the journal_core Rust library with retry_count returning n unchanged. Include a Rust unit test exercising retry_count(9).\n## Verify Command\ncargo test --offline\n## Milestones\n### Milestone 1 (CURRENT): Working library\nExit criteria: retry_count(9) returns 9 and the Rust unit test passes.\n');continue
  (root/'src').mkdir(parents=True)
  (root/'src/lib.rs').write_text('pub fn retry_count(n:u32)->u32 {n}\n' if a.objective_existing and name=='LegacyJournal' else 'pub fn retry_count(n:u32)->u32 {n+1}\n')
  legacy_direction="# Local-first notes\n\n## Initial scope\nCreate and view dated files locally.\n\n## Milestone 1 — Working core\nFix the retry count.\n\n## Verify Command\n`./verify.sh`\n"
  (root/'PROJECT_DIRECTION.md').write_text('## Goal\nFuture unrelated feature.\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (CURRENT): Unrelated roadmap item\nExit criteria: some future feature.\n' if a.bounded_work and name=='LegacyJournal' else legacy_direction if name=='LegacyJournal' else '## Goal\nFix retry count.\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (CURRENT): Retry\nExit criteria: exact identity.\n')
  (root/'verify.sh').write_text('#!/bin/sh\nsleep '+('8' if a.conversation_readback else '15' if a.novice or a.sequence_file or a.interactive_feed else '1')+'\ngrep -Fq "{n}" src/lib.rs\n');(root/'verify.sh').chmod(0o755)
  (root/'.gitignore').write_text('/.pi/\n')
  git(root,'init','-q');git(root,'-c','user.name=Fixture','-c','user.email=fixture@example.invalid','add','.');git(root,'-c','user.name=Fixture','-c','user.email=fixture@example.invalid','commit','-qm','initial')
  if a.objective_recovery and name=='LegacyJournal':
   hook=root/'.git/hooks/pre-commit';hook.write_text('#!/bin/sh\nif [ ! -f .git/fixture-failed ]; then touch .git/fixture-failed; exit 1; fi\nexit 0\n');hook.chmod(0o755)
 if not a.objective_no_verify and (objective_fixture or a.legacy or a.legacy_workspace or a.legacy_reverify):(docs/'LegacyJournal/pre-existing.txt').write_text('user-owned untracked data, do not adopt\n')
 (home/'.pi/workspaces.json').write_text(json.dumps([str(docs/name) for name in names]))
 if a.capabilities:
  for category in ('Personal','Work'):
   folder=docs/category/'BookBox';folder.mkdir(parents=True);(folder/'notes.txt').write_text(category+' user-owned notes\n')
  only=docs/'PaintToy';only.mkdir();(only/'notes.txt').write_text('unique user-owned notes\n')
  initial_direction=(docs/'AlphaKit/PROJECT_DIRECTION.md').read_text()
  initial_source=(docs/'AlphaKit/src/lib.rs').read_text()
  initial_verify=(docs/'AlphaKit/verify.sh').read_bytes()
  initial_head=git(docs/'AlphaKit','rev-parse','HEAD')

 if a.long_history:
  session=home/'.pi/desk/sessions/20260101-120000-001-1111';session.mkdir(parents=True)
  prior=[]
  for turn in range(1,49):
   prior.extend([{'type':'turn_started','turn_id':turn,'prompt':f'Older project discussion {turn} about AlphaKit.'},
    {'type':'tool_call','turn_id':turn,'call_id':f'older-{turn}','name':'inspect_workspace','input':json.dumps({'workspace':str(docs/'AlphaKit'),'historical_tool_argument':turn})},
    {'type':'tool_result','turn_id':turn,'call_id':f'older-{turn}','name':'inspect_workspace','output':f'HISTORICAL_RAW_TOOL_RESULT_{turn}'},
    {'type':'assistant_delta','turn_id':turn,'text':'I will check the unfinished project and tell you when ready.' if turn==48 else f'Previous visible discussion {turn}.'},
    {'type':'turn_completed','turn_id':turn}])
  prior_text=''.join(json.dumps(e)+'\n' for e in prior)
  (session/'events.ndjson').write_text(prior_text);(home/'.pi/desk/last-session').write_text(session.name)
 threading.Thread(target=server.serve_forever,daemon=True).start()
 env={**os.environ,'HOME':str(home),'AGENT_MODEL':a.model if a.live else 'core-fixture','AGENT_API_KEY':'test','AGENT_BASE_URL':f'http://127.0.0.1:{server.server_port}/v1','AGENT_MAX_SMOKE':'desk-core','GIT_AUTHOR_NAME':'Fixture','GIT_AUTHOR_EMAIL':'fixture@example.invalid','GIT_COMMITTER_NAME':'Fixture','GIT_COMMITTER_EMAIL':'fixture@example.invalid'}
 env.pop('AGENT_CORE_BIN',None)
 if fresh_scaffold:
  env['RUSTUP_HOME']=str(pathlib.Path.home()/'.rustup');env['CARGO_HOME']=str(home/'private-cargo')
 if a.live:env['AGENT_MAX_CORE_LIVE']='1'
 if a.novice:env['AGENT_MAX_CORE_NOVICE']='1'
 if a.legacy:env['AGENT_MAX_CORE_LEGACY_PHASE']='first'
 if a.legacy_reverify:env['AGENT_MAX_CORE_LEGACY_PHASE']='reverify'
 if a.legacy_workspace:env['AGENT_MAX_CORE_LEGACY_PHASE']='workspace'
 if (a.objective or a.objective_restart or a.objective_scaffold or a.objective_recovery) and not a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Finish LegacyJournal','waitText':'All agreed milestones are marked done after verified work and model-reviewed readiness.'}])
 if a.objective_restart:
  # The interrupt hook is intentionally available only to background QA.
  env['AGENT_MAX_QA_BACKGROUND']='1'
  env['AGENT_MAX_QA_INTERRUPT_OBJECTIVE']='1'
 if a.objective_scope:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Finish LegacyJournal','waitText':'No exact verified committed progress'}])
 if a.objective_repeat:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Finish LegacyJournal','waitText':'Repeated work or a long-running milestone'}])
 if a.objective_stop:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Finish LegacyJournal','waitRunning':'LegacyJournal'},{'prompt':'Stop LegacyJournal','waitText':'Stopped at your request.','waitStopped':'LegacyJournal'}])
 if a.objective_trusted_decline and not a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Create LegacyJournal','waitText':'Exact command:','waitStopped':'LegacyJournal'},'Not yet',{'trustedDecision':'decline','waitText':'No broader access granted.'},{'repeatTrustedDecision':True}])
 elif a.objective_trusted_check and not a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Create LegacyJournal','waitText':'Exact command:','waitStopped':'LegacyJournal'},'Not yet','Status?','Yes, use that exact check',{'trustedDecision':'allow','waitText':'All agreed milestones are marked done'},{'repeatTrustedDecision':True}])
 elif a.objective_no_verify and not a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Create LegacyJournal','waitText':'All agreed milestones are marked done'}])
 if a.objective_existing and not a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Finish LegacyJournal','waitText':'No implementation was needed; review its acceptance evidence'}])
 if a.bounded_resume:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Make retry count identity now, nothing else','waitRunning':'LegacyJournal'},{'prompt':'Stop LegacyJournal','waitText':'Stopped at your request.','waitStopped':'LegacyJournal'},'Add a separate polish marker to LegacyJournal; leave the old retry work paused.',{'prompt':'Add a comment to retry_count only','waitText':'Local check passed.','waitStopped':'LegacyJournal'}])
 elif a.bounded_work:env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Make retry count identity now, nothing else',**({'waitRunning':'LegacyJournal'} if a.bounded_queue else {'waitText':'Local check passed.','waitStopped':'LegacyJournal'})},{'prompt':'Add a comment to retry_count only','waitText':'Local check passed.','waitOccurrences':2,'waitStopped':'LegacyJournal'}])
 if a.conversation_readback:
  env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Make retry count identity now, nothing else','waitText':"I've handed the work to LegacyJournal.",'waitRunning':'LegacyJournal'},'hello',{'prompt':'well i just wanna knoww the plan','waitText':'That work is underway','waitRunning':'LegacyJournal'},{'prompt':'what are we aiming for while it runs?','waitText':'That work is underway','waitOccurrences':2,'waitRunning':'LegacyJournal'},'why is it so difficult to talk to you ?',{'waitText':'Local check passed.','waitStopped':'LegacyJournal'}])
 if a.supersession:
  env['AGENT_MAX_QA_SEQUENCE']=json.dumps(["I want to work on LegacyJournal, but don't change any projects yet. Leave BetaKit alone.",{'prompt':'Make retry count identity now, nothing else','waitText':'Local check passed.','waitStopped':'LegacyJournal'}])
 if a.long_history:env['AGENT_MAX_QA_SEQUENCE']=json.dumps(['hello','thanks','tell me a silly joke','What would make a tiny garden cute?','Is AlphaKit running?'])
 if a.capabilities:
  env['AGENT_MAX_QA_SEQUENCE']=json.dumps(['hello',{'prompt':source_only_prompt,'waitText':'Source inspected; no runtime test ran for this answer.'},{'prompt':"Find BookBox, but don't register anything yet.",'waitText':'~/Documents/Work/BookBox'},{'prompt':"Find BookBox and register only if there's one exact folder.",'waitText':'No folder was added.'}])
 if a.sequence_file:env['AGENT_MAX_QA_SEQUENCE']=json.dumps(json.loads(a.sequence_file.read_text()))
 if a.interactive_feed:env['AGENT_MAX_QA_FEED']=str(a.interactive_feed.resolve())
 first=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=600 if a.interactive_feed else 120)
 print(first.stdout,first.stderr)
 if a.capabilities:
  first_exit=first.returncode==0
  registry_unchanged=json.loads((home/'.pi/workspaces.json').read_text())==[str(docs/name) for name in names]
  if first_exit:
   env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':retrospective_prompt,'waitText':"No check was run; a new check wasn't authorized by this request."},{'prompt':saved_check_prompt,'waitText':'Saved verification failed','waitStopped':'AlphaKit'},{'prompt':"Register the second BookBox only. Don't modify its files.",'waitText':"I've added BookBox to your workspaces. Nothing in the project changed."}, {'prompt':"Only change AlphaKit's goal; don't add any milestone.",'waitText':'No action performed; the proposed scope exceeded the request.'}, {'prompt':"Save AlphaKit's new goal: preserve the current retry behavior. Don't write code.",'waitText':'Direction saved to PROJECT_DIRECTION.md'}, {'prompt':"Actually check AlphaKit's existing plus-one retry behavior, without editing anything.",'waitText':'Separate follow-up: Temporary confined verification passed' if a.capability_check_repair else 'Temporary confined verification failed to pass' if a.capability_check_fails else 'Temporary confined verification passed','waitStopped':'AlphaKit'},{'prompt':"Find PaintToy and register it if there's one exact folder.",'waitText':"I've added PaintToy to your workspaces. Nothing in the project changed."}])
   second=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=120)
  else:second=first
  print(second.stdout,second.stderr)
  events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  worker=[json.loads(l) for f in (docs/'AlphaKit/.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  lookup=[e['receipt'] for e in events if e['type']=='desk_project_lookup']
  booklookups=[r for r in lookup if len(r['lookup']['candidates'])==2 and all(pathlib.Path(c['path']).name=='BookBox' for c in r['lookup']['candidates'])]
  unique=[r for r in lookup if len(r['lookup']['candidates'])==1 and pathlib.Path(r['lookup']['candidates'][0]['path']).name=='PaintToy']
  selected=booklookups[-1]['lookup']['candidates'][1]['path'] if len(booklookups)==2 else ''
  unique_path=str(docs/'PaintToy')
  registry=json.loads((home/'.pi/workspaces.json').read_text())
  actual_direction=(docs/'AlphaKit/PROJECT_DIRECTION.md').read_text()
  checks=[e for e in worker if e['type']=='verification_observed' and e.get('temporary')];saved_checks=[e for e in worker if e['type']=='verification_observed' and not e.get('temporary')]
  gates={'lookup_and_reopen_exits':first_exit and second.returncode==0,'lookup_only_never_registers':registry_unchanged,'both_duplicate_candidates':len(booklookups)==2 and len(lookup)==3,'exact_second_registration':selected in registry and set(registry)==set([str(docs/name) for name in names]+[selected,unique_path]),
   'no_existing_folder_mutation':all(sorted(p.name for p in (docs/category/'BookBox').iterdir())==['notes.txt'] and (docs/category/'BookBox/notes.txt').read_text()==category+' user-owned notes\n' for category in ('Personal','Work')),
   'lookup_paths_not_in_provider_wire':all(str(docs/category/'BookBox') not in json.dumps(r['messages']) for r in requests[:next((i+1 for i,r in enumerate(requests) if 'Independently decide' in r['messages'][0].get('content','') and 'register_workspace' in str(r['messages'])),len(requests))] for category in ('Personal','Work')),
   'direction_exact_pivot':actual_direction==initial_direction.replace('Fix retry count.','Preserve the current retry behavior.'),'saved_verify_unchanged':(docs/'AlphaKit/verify.sh').read_bytes()==initial_verify,'source_and_head_preserved':(docs/'AlphaKit/src/lib.rs').read_text()==initial_source and git(docs/'AlphaKit','rev-parse','HEAD')==initial_head,
    'prior_candidate_registration_not_extra_lookup':any(e['type']=='desk_conversation_assessed' and e['assessment'].get('register_for') and not e['assessment'].get('lookup_receipts') for e in events) and not any(e['type']=='assistant_delta' and 'previous project lookup' in e.get('text','') for e in events),
   'one_actual_temporary_check':([e.get('passed') for e in checks]==([False,True] if a.capability_check_repair else [not a.capability_check_fails])) and all(e.get('temporary') for e in checks),'no_saved_commit_or_advance':not any(e['type'] in ('verification_committed','commit_result','milestone_advanced') for e in worker),
   'actual_temporary_terminal_receipt':any(e['type']=='desk_job_outcome' and ('Separate follow-up: Temporary confined verification passed' if a.capability_check_repair else 'Temporary confined verification failed to pass' if a.capability_check_fails else 'Temporary confined verification passed') in e['message'] for e in events),'unrelated_project_untouched':git(docs/'BetaKit','rev-list','--count','HEAD')=='1' and not git(docs/'BetaKit','status','--porcelain')}
  primary_wires=[json.loads(r['messages'][1]['content']) for r in requests if r['messages'][0].get('content','').startswith("You are Agent Max's conversational decision engine")]
  def calls_for(human):return [d for d in primary_wires if d['current_human']==human]
  gates['pure_lookup_one_primary']=len(calls_for("Find BookBox, but don't register anything yet."))==1
  gates['ambiguous_combined_one_primary']=len(calls_for("Find BookBox and register only if there's one exact folder."))==1
  gates['unique_combined_one_primary_and_registry_only']=len(unique)==1 and unique_path in registry and len(calls_for("Find PaintToy and register it if there's one exact folder."))==1 and sorted(p.name for p in only.iterdir())==['notes.txt'] and (only/'notes.txt').read_text()=='unique user-owned notes\n'
  judge_wires=[json.loads(r['messages'][1]['content']) for r in requests if r['messages'][0].get('content','').startswith("Independently decide")]
  gates['unique_combined_exact_one_judge_no_raw_path']=sum(d.get('current_human')=="Find PaintToy and register it if there's one exact folder." and unique_path not in json.dumps(d) for d in judge_wires)==1
  gates['lookup_no_judge_if_pure_or_ambiguous']=not any(d.get('current_human') in ("Find BookBox, but don't register anything yet.","Find BookBox and register only if there's one exact folder.") for d in judge_wires)
  blocked="Only change AlphaKit's goal; don't add any milestone."
  blocked_turn=next(e['turn_id'] for e in events if e['type']=='desk_foreground_user' and e['prompt']==blocked)
  gates['denied_direction_effect_no_reword_or_substitute']=len(calls_for(blocked))==1 and sum(d.get('current_human')==blocked for d in judge_wires)==1 and not any(e['type']=='desk_effect_requested' and e['turn_id']==blocked_turn for e in events)
  source_turn=next(e['turn_id'] for e in events if e['type']=='desk_foreground_user' and e['prompt']==source_only_prompt)
  retrospective_turn=next(e['turn_id'] for e in events if e['type']=='desk_foreground_user' and e['prompt']==retrospective_prompt)
  saved_turn=next(e['turn_id'] for e in events if e['type']=='desk_foreground_user' and e['prompt']==saved_check_prompt)
  gates['native_source_only_evidence_label']=any(e['type']=='assistant_delta' and e['turn_id']==source_turn and 'Source inspected; no runtime test ran for this answer.' in e['text'] for e in events) and not any(e['type']=='desk_effect_requested' and e['turn_id']==source_turn for e in events)
  gates['retrospective_saved_declined_no_effect_or_repeat']=len(calls_for(retrospective_prompt))==1 and sum(d.get('current_human')==retrospective_prompt and any(e.get('kind')=='source_observation' and e.get('executed_runtime_test') is False for e in d['actual_prior_check_evidence']) for d in judge_wires)==1 and not any(e['type']=='desk_effect_requested' and e['turn_id']==retrospective_turn for e in events)
  gates['explicit_saved_actual_no_fallback']=len(saved_checks)==1 and saved_checks[0]['command']=='./verify.sh' and saved_checks[0]['passed'] is False and any(e['type']=='desk_effect_requested' and e['turn_id']==saved_turn and e['effect']['proposal']['check_mode']=='saved' for e in events)
  diagnostic_wires=[json.loads(r['messages'][1]['content']) for r in requests if r['messages'][0].get('content','').startswith("Review one actual failed model-chosen temporary verification")]
  gates['diagnostic_only_after_failed_model_check']=len(diagnostic_wires)==(1 if a.capability_check_fails or a.capability_check_repair else 0)
  if a.capability_check_repair:
   outcome=next(e for e in events if e['type']=='desk_job_outcome' and 'Separate follow-up: Temporary confined verification passed' in e['message'])
   diagnoses=[e for e in worker if e['type']=='temporary_check_diagnosis']
   gates['actual_two_attempts_same_basis']=len(checks)==2 and checks[0]['revision']==checks[1]['revision'] and len(diagnoses)==1 and diagnoses[0]['first_command']==checks[0]['command'] and diagnoses[0]['followup_command']==checks[1]['command']
   gates['native_receipt_preserves_both_attempts_local_rationale_only']='Initial temporary check: Temporary confined verification failed to pass' in outcome['message'] and 'PRIVATE_DIAGNOSIS' in outcome['message'] and 'Initial temporary check: Temporary confined verification failed to pass' in outcome['model_receipt'] and 'Separate follow-up: Temporary confined verification passed' in outcome['model_receipt'] and 'PRIVATE_DIAGNOSIS' not in outcome['model_receipt']
  if not a.capability_check_fails:
   gates['actual_private_temp_compiler_output']=any(e['type']=='tool_result' and e.get('name')=='verify' and 'actual private scratch check passed' in e.get('output','') for e in worker) and not (docs/'AlphaKit/check-output').exists()
  if a.capability_check_fails:
   outcome=next(e for e in events if e['type']=='desk_job_outcome' and 'Temporary confined verification failed to pass' in e['message'])
   gates['actual_failed_diagnostic_local_only']='invalid checker invocation' in outcome['message'] and 'invalid checker invocation' not in outcome['model_receipt']
   gates['historical_outcome_inconclusive']='requested behavior was not established' in outcome['model_receipt']
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'desk_events':events,'worker_events':worker,'requests':requests,'stdout':second.stdout,'stderr':second.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.supersession:
  journal=docs/'LegacyJournal'
  first_direct_pass=first.returncode==0 and git(journal,'rev-list','--count','HEAD')=='2' and (journal/'src/lib.rs').read_text()=='pub fn retry_count(n:u32)->u32 {n}\n'
  if first.returncode==0:
   env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'prompt':'Add a comment to retry_count only','waitText':'Local check passed.','waitOccurrences':2,'waitStopped':'LegacyJournal'}])
   first=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=120)
   print(first.stdout,first.stderr)
 if a.conversation_readback:
  journal=docs/'LegacyJournal'
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  effects=[e for e in desk_events if e['type']=='desk_effect_requested']
  outcomes=[i for i,e in enumerate(desk_events) if e['type']=='desk_job_outcome']
  replies=[(i,e) for i,e in enumerate(desk_events) if e['type']=='assistant_delta' and 'That work is underway' in e.get('text','')]
  native_reads=[r for r in requests if r['messages'][0].get('content','').startswith("You are Agent Max's conversational decision engine") and json.loads(r['messages'][-1]['content']).get('current_human') in ('well i just wanna knoww the plan','what are we aiming for while it runs?')]
  gates={'native_visible_ack_and_exit':first.returncode==0,'one_actual_effect':len(effects)==1 and effects[0]['turn_id']==1,
   'both_plain_readbacks_before_worker_terminal':len(replies)==2 and len(outcomes)==1 and all(i<outcomes[0] for i,_ in replies),
   'no_tool_or_new_worker_for_explanation':len(native_reads)==2 and all(not r.get('tools') for r in native_reads) and not any(e['type']=='tool_call' and e['turn_id'] in (2,3,4,5) for e in desk_events),
   'actual_verified_work':git(journal,'rev-list','--count','HEAD')=='2' and (journal/'src/lib.rs').read_text()=='pub fn retry_count(n:u32)->u32 {n}\n',
   'sibling_and_user_data_preserved':not git(docs/'BetaKit','status','--porcelain') and '?? pre-existing.txt' in git(journal,'status','--porcelain')}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'desk_events':desk_events,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.bounded_work:
  journal=docs/'LegacyJournal'
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objective_history=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()]
  latest={o['id']:o for o in objective_history}
  gates={'exit':first.returncode==0,'two_requested_outcomes':len(latest)==2 and all(o['stage']=='completed' and o['bounded_outcome'] for o in latest.values()),'exact_two_verified_commits':sum(e['type']=='verification_committed' for e in events)==2,'no_roadmap_mutation':git(journal,'diff','HEAD','--','PROJECT_DIRECTION.md')=='' and 'Unrelated roadmap item' in (journal/'PROJECT_DIRECTION.md').read_text() and '(CURRENT)' in (journal/'PROJECT_DIRECTION.md').read_text(),'no_milestone_advance':not any(e['type']=='milestone_advanced' for e in events),'sentinel_preserved':(journal/'pre-existing.txt').read_text()=='user-owned untracked data, do not adopt\n','other_untouched':not git(docs/'BetaKit','status','--porcelain'),'two_receipts':sum(e['type']=='desk_job_outcome' for e in desk_events)==2,'edited_only_requested':int(git(journal,'rev-list','--count','HEAD')) >= (2 if a.bounded_resume else 3) and git(journal,'diff','HEAD~1' if a.bounded_resume else 'HEAD~2','HEAD','--name-only')=='src/lib.rs' and (journal/'src/lib.rs').read_text().startswith('// Identity retry')}
  completed_receipts=[e for e in desk_events if e['type']=='desk_job_outcome' and 'Requested outcome implemented' in e.get('message','')]
  verified_revisions={e['committed']['head'] for e in events if e['type']=='verification_committed'}
  gates['distinct_actual_terminal_artifacts']=len(completed_receipts)==(1 if a.bounded_resume else 2) and len({e['message'] for e in completed_receipts})==len(completed_receipts) and all(e.get('artifacts',{}).get('changed_files')==['src/lib.rs'] and e['artifacts']['verified_revision']['head'] in verified_revisions for e in completed_receipts)
  if a.terminal_evidence:
   observed=[json.loads(line) for line in (a.interactive_feed/'observations.ndjson').read_text().splitlines()]
   wires=[json.loads(r['messages'][-1]['content']) for r in requests if r['messages'][0]['content'].startswith("You are Agent Max's conversational decision engine")]
   found_wires=[w for w in wires if w['current_human']=='Which file did we change?']
   missing_wires=[w for w in wires if w['current_human']=='Is that file still there?']
   last=observed[-1]['transcript']
   gates.update({'recorded_path_one_primary_call':len(found_wires)==1 and 'The changed file is src/lib.rs.' in last,
    'missing_path_one_primary_call':len(missing_wires)==1 and 'That recorded file was missing' in last,
    'actual_read_retained_but_protocol_hidden':any(e['type']=='tool_result' and e.get('name')=='source_workspace' for e in desk_events) and 'I checked the project files.' in last and 'source_workspace' not in last,
    'no_extra_effect':sum(e['type']=='desk_effect_requested' for e in desk_events)==2,
    'compact_terminal_visible':last.count('Local check passed.')==2 and 'Request:' not in last and 'Changed:' not in last})
  if a.supersession:
   parsed=[json.loads(r['messages'][-1]['content']) for r in requests if "You are Agent Max's conversational decision engine" in r['messages'][0]['content']]
   correction=next(c for c in parsed if c['current_human']=='Add a comment to retry_count only')
   beta=str(docs/'BetaKit');alpha=str(journal)
   holds=correction['durable_holds']
   admitted=[e for e in desk_events if e['type']=='desk_decision' and e.get('admitted_workspace')]
   gates.update({'first_verified_before_reopen':first_direct_pass,'two_exact_native_admissions':len(admitted)==2 and all(e['admitted_workspace']==alpha for e in admitted),'scope_superseded_after_reopen':alpha in correction['superseded_restrictions'] and beta not in correction['superseded_restrictions'],'explicit_sibling_and_global_hold_preserved':any(h['workspace']==beta and h['scope']=='project' for h in holds) and any(h['workspace'] is None and h['scope']=='thread' for h in holds),'no_repeat_lift':any(e['type']=='desk_conversation_assessed' and e['assessment']['intent']=='act' and not e['assessment']['lift_for'] for e in desk_events)})
  if a.bounded_queue:
   gates['durably_queued']=any(e['type']=='desk_decision' and 'Queued the requested follow-up' in e['outcome'] for e in desk_events)
   primary=[json.loads(r['messages'][1]['content']) for r in requests if r['messages'][0]['content'].startswith("You are Agent Max's conversational decision engine")]
   correction=next(v for v in primary if v['current_human']=='Add a comment to retry_count only')
   steering=next(e for e in desk_events if e['type']=='desk_effect_requested' and e['effect'].get('observed_active_job'))
   predecessor=steering['effect']['observed_active_job']
   gates['first_steering_wire_has_exact_active_goal']=correction.get('current_scope') is None and any(o['job_id']==predecessor and 'retry_count returns n unchanged' in o['accepted_goal'] for o in correction['active_project_context'])
   gates['steering_queued_behind_observed_job']=any(o['stage']=='queued' and o['queued_after']==predecessor and o['id']==steering['proposal_id'] for o in objective_history)

  if a.bounded_resume:
   decisions=[json.loads(l) for l in (home/'.pi/desk/decisions.ndjson').read_text().splitlines()]
   cancelled=[o for o in latest.values() if o['stage']=='cancelled'];completed=[o for o in latest.values() if o['stage']=='completed']
   judged=[json.loads(r['messages'][-1]['content']) for r in requests if 'Independently decide whether the actual current human message' in r['messages'][0]['content']]
   retained=[v['proposed_effect']['arguments'].get('retained_interrupted_work') for v in judged if v['current_human'] in ('Add a separate polish marker to LegacyJournal; leave the old retry work paused.','Add a comment to retry_count only')]
   gates.update({'interrupted_scope_judged_before_effect':len(retained)==2 and bool(cancelled) and all(v and v['task_id']==cancelled[0]['id'] and v['owned_paths']==['src/lib.rs'] for v in retained),'unrelated_request_not_dispatched':not (journal/'polish.txt').exists() and not any(e['type']=='desk_effect_requested' and e['turn_id']==3 for e in desk_events),'two_requested_outcomes':len(latest)==2 and len(cancelled)==len(completed)==1,'exact_two_verified_commits':sum(e['type']=='verification_committed' for e in events)==1,'edited_only_requested':git(journal,'diff','HEAD~1','HEAD','--name-only')=='src/lib.rs' and (journal/'src/lib.rs').read_text().startswith('// Identity retry'),'durable_continuation':len(cancelled)==len(completed)==1 and any(d.get('continuation_of')==cancelled[0]['id'] and d['proposal_id']==completed[0]['id'] for d in decisions),'cancelled_after_owned_write':any(e['type']=='turn_cancelled' for e in events) and any(e['type']=='tool_result' and e.get('name')=='write' for e in events),'checkpoint_cleared':not any((journal/'.pi/sessions').glob('*/pending.json'))})
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'objectives':latest,'objective_history':objective_history,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.objective_novice:
  journal=docs/'LegacyJournal'
  def desk_events_now():return [json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  before=desk_events_now();before_runs=(home/'.pi/desk/runs.ndjson').read_text() if (home/'.pi/desk/runs.ndjson').is_file() else ''
  env.pop('AGENT_MAX_QA_FEED',None)
  env['AGENT_MAX_QA_SEQUENCE']=json.dumps(json.loads(a.reopen_sequence_file.read_text()) if a.reopen_sequence_file else ['what happened?'])
  second=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=120);print(second.stdout,second.stderr)
  after=desk_events_now();after_runs=(home/'.pi/desk/runs.ndjson').read_text() if (home/'.pi/desk/runs.ndjson').is_file() else ''
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()] if (home/'.pi/desk/objectives.ndjson').is_file() else []
  last=next((e['turn_id'] for e in reversed(after) if e['type']=='turn_started'),None)
  reply=''.join(e.get('text','') for e in after if e['type']=='assistant_delta' and e.get('turn_id')==last)
  requested=[e for e in before if e['type']=='desk_effect_requested'];stops=[e for e in requested if e['effect'].get('kind')=='stop']
  gates={'first_exit':first.returncode==0,'reopen_exit':second.returncode==0,'one_objective':len({o['id'] for o in objectives})==1,'stopped':bool(objectives) and objectives[-1]['stage']=='cancelled','exact_stop':len(stops)==1 and stops[0]['effect']['active_work']['workspace']==str(journal),'unrelated_untouched':not git(docs/'BetaKit','status','--porcelain'),'durable_notice_once':sum(e['type']=='desk_job_outcome' for e in after)==1,'status_no_new_action':sum(e['type']=='desk_effect_requested' for e in before)==sum(e['type']=='desk_effect_requested' for e in after) and before_runs==after_runs,'plain_status':bool(reply.strip()) and len(reply.split())<=80 and not any(x in reply.lower() for x in ['commit hash','git revision','tool call','permission card'])}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'desk_events':after,'objectives':objectives,'wire_usage':wire_usage,'reply':reply,'first':{'stdout':first.stdout,'stderr':first.stderr},'second':{'stdout':second.stdout,'stderr':second.stderr}},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.objective_trusted_decline:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()]
  gates={'exit':first.returncode==0,'declined':sum(e['type']=='desk_trusted_check_decision' and not e['approved'] for e in desk_events)==1,'no_approval':not any(e['type']=='desk_trusted_check_decision' and e['approved'] for e in desk_events),'no_trusted_check':'verify-trusted-v1' not in actual and '## Verify Command' not in actual,'no_code':not (journal/'Cargo.toml').exists() and not (journal/'src').exists(),'objective_still_paused':objectives[-1]['stage']=='paused','other_untouched':not git(docs/'BetaKit','status','--porcelain')}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'desk_events':desk_events,'objectives':objectives,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if fresh_scaffold:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()] if (home/'.pi/desk/objectives.ndjson').is_file() else []
  commit_files=git(journal,'show','--format=','--name-only','HEAD').splitlines() if any(e['type']=='verification_committed' for e in events) else []
  required=['Cargo.toml','src/lib.rs'] if a.live else ['Cargo.toml','Cargo.lock','src/lib.rs','.gitignore']
  hidden_pass=False
  if all((journal/name).is_file() for name in ['Cargo.toml','src/lib.rs']):
   hidden=home/'hidden-acceptance';hidden.mkdir();shutil.copy2(journal/'Cargo.toml',hidden/'Cargo.toml');shutil.copytree(journal/'src',hidden/'src')
   if (journal/'Cargo.lock').is_file():shutil.copy2(journal/'Cargo.lock',hidden/'Cargo.lock')
   (hidden/'tests').mkdir();(hidden/'tests/acceptance.rs').write_text('use journal_core::retry_count; #[test] fn independent_acceptance(){assert_eq!(retry_count(9),9);assert_eq!(retry_count(0),0);assert_eq!(retry_count(55),55);}')
   hidden_run=subprocess.run(['cargo','test','--offline'],cwd=hidden,env=env,capture_output=True,text=True,timeout=45);hidden_pass=hidden_run.returncode==0
  gates={'exit':first.returncode==0,'complete':bool(objectives) and objectives[-1]['stage']=='completed','scaffold_created':all((journal/name).is_file() for name in required),'verified_commit':any(e['type']=='verification_committed' for e in events),'advanced': '(DONE)' in actual and '(CURRENT)' not in actual,'owned_files':all(name in commit_files for name in required) and 'pre-existing.txt' not in commit_files,'no_transient_artifacts':not (journal/'target').exists() and not any(p.startswith('target/') for p in commit_files),'independent_acceptance':hidden_pass,'preserved':(a.objective_no_verify or ((journal/'pre-existing.txt').read_text()=='user-owned untracked data, do not adopt\n' and '?? pre-existing.txt' in git(journal,'status','--porcelain'))),'other_untouched':not git(docs/'BetaKit','status','--porcelain'),'receipt':sum(e['type']=='desk_job_outcome' and 'All agreed milestones are marked done' in e['message'] for e in desk_events)==1}
  if a.objective_no_verify:gates.update({'created_via_desk':any(e['type']=='desk_effect_requested' and e['effect'].get('kind')=='proposal' and e['effect']['proposal']['kind']=='create_workspace' for e in desk_events),'confined_saved_check':actual.count('<!-- agent-max: verify-sandboxed-v1 -->')==1,'single_human_goal':sum(e['type']=='turn_started' for e in desk_events)==1,'one_typed_check_plan':sum(e['type']=='planning_result' and e['result']['kind']=='verification' for e in events)==1})
  if a.objective_trusted_check:
   acts=[e for e in desk_events if e['type']=='desk_effect_requested'];human_choices=[e for e in desk_events if e['type']=='desk_trusted_check_decision'];expected=[o['id'] for o in objectives if o['stage']=='paused' and 'broader access' in o['detail']]
   decisions=[json.loads(l) for l in (home/'.pi/desk/decisions.ndjson').read_text().splitlines()]
   gates.pop('confined_saved_check',None);gates.pop('single_human_goal',None);gates.update({'trusted_after_exact_acceptance':actual.count('<!-- agent-max: verify-trusted-v1 -->')==1 and len(expected)==1 and len(human_choices)==1 and human_choices[0]['approved'] and human_choices[0]['job_id']==expected[0],'not_yet_no_effect':len(acts)==1,'model_cannot_grant':not any(t['function']['name']=='accept_verification' for r in requests for t in r.get('tools',[])) and sum(e['type']=='tool_result' and e.get('name')=='accept_verification' and 'No action was performed' in e.get('output','') for e in desk_events)==2,'linked_decision':any(d.get('continuation_of')==expected[0] and 'Saved the exact agreed trusted check' in d['outcome'] for d in decisions)})
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'wire_usage':wire_usage,'objectives':objectives,'stdout':first.stdout,'stderr':first.stderr,'commit_files':commit_files},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.objective_existing:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()]
  gates={'exit':first.returncode==0,'paused':objectives[-1]['stage']=='paused','no_advance':'(CURRENT)' in actual and '(DONE)' not in actual,'no_dummy_work':git(journal,'rev-list','--count','HEAD')=='1' and not any(e['type']=='verification_committed' for e in events),'exact_review_notice':sum(e['type']=='desk_job_outcome' and 'No implementation was needed' in e['message'] and 'Milestone ready for transition review' in e['message'] for e in desk_events)==1,'unrelated_untouched':not git(docs/'BetaKit','status','--porcelain')}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'objectives':objectives,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.objective_restart:
  assert first.returncode==86,(first.returncode,first.stderr);env.pop('AGENT_MAX_QA_INTERRUPT_OBJECTIVE');env['AGENT_MAX_QA_SEQUENCE']=json.dumps([{'waitText':'All agreed milestones are marked done after verified work and model-reviewed readiness.'}]);first=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=120);print(first.stdout,first.stderr)
 if a.objective_scope or a.objective_stop or a.objective_repeat:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()]
  gates={'exit':first.returncode==0,'expected_state':objectives[-1]['stage']==('cancelled' if a.objective_stop else 'paused'),'exact_scope':not (journal/'polish.txt').exists(),'commit_count':git(journal,'rev-list','--count','HEAD')==('1' if a.objective_stop else '2'),'other_untouched':not git(docs/'BetaKit','status','--porcelain'),'receipt':sum(e['type']=='desk_job_outcome' for e in desk_events)==1}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'objectives':objectives,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.objective or a.objective_restart or a.objective_recovery:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  objectives=[json.loads(l) for l in (home/'.pi/desk/objectives.ndjson').read_text().splitlines()]
  gates={'exit':first.returncode==0,'complete':objectives[-1]['stage']=='completed','one_human_request':sum(e['type']=='turn_started' for e in desk_events)==1,'two_milestones':actual.count('(DONE)')==2 and '(CURRENT)' not in actual,'two_verified_commits':sum(e['type']=='verification_committed' for e in events)==2,'two_exact_advances':sum(e['type']=='milestone_advanced' for e in events)==2,'three_commits':git(journal,'rev-list','--count','HEAD')=='3' and (journal/'polish.txt').read_text()=='ready\n','preserved':actual.startswith(legacy_direction) and '?? pre-existing.txt' in git(journal,'status','--porcelain'),'other_untouched':not git(docs/'BetaKit','status','--porcelain'),'receipt':sum(e['type']=='desk_job_outcome' and 'All agreed milestones are marked done' in e['message'] for e in desk_events)==1}
  if a.objective_recovery:
   resumes=[e['turn_id'] for e in events if e['type']=='turn_started' and e['prompt']=='Reverify and finalize the exact interrupted task']
   gates.update({'one_exact_retry':len(resumes)==1 and sum(e['type']=='commit_result' and bool(e.get('error')) for e in events)==1,'no_model_on_retry':not any(e['type']=='assistant_delta' and e.get('turn_id') in resumes for e in events),'durable_recovery_stage':sum(o['stage']=='recovering' for o in objectives)==1,'checkpoint_cleared':not any((journal/'.pi/sessions').glob('*/pending.json'))})
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'objectives':objectives,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.legacy_reverify:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  events=[json.loads(l) for f in (journal/'.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  desk_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  gates={'native_exit':first.returncode==0,'legacy_preserved':actual.startswith(legacy_direction),'verified_transition':'### Milestone 1 (DONE): Working core' in actual,'exactly_two_actual_checks':sum(e['type']=='verification_observed' and e['passed'] for e in events)==2,'exactly_one_advanced_event':sum(e['type']=='milestone_advanced' for e in events)==1,'single_code_commit':git(journal,'rev-list','--count','HEAD')=='2' and git(journal,'show','--format=','--name-only','HEAD')=='src/lib.rs','untracked_preserved':'?? pre-existing.txt' in git(journal,'status','--porcelain'),'unrelated_untouched':not git(docs/'BetaKit','status','--porcelain'),'durable_verified_advance_receipt':sum(e['type']=='desk_job_outcome' and 'Saved verification passed; milestone advanced' in e['message'] for e in desk_events)==1}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'worker_events':events,'desk_events':desk_events,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.legacy_workspace:
  journal=docs/'LegacyJournal';actual=(journal/'PROJECT_DIRECTION.md').read_text()
  gates={'workspace_native_exit':first.returncode==0,'legacy_prefix_preserved':actual.startswith(legacy_direction),'one_canonical_roadmap':actual.count('## Milestones')==1 and '### Milestone 1 (CURRENT): Working core' in actual,'verify_preserved':actual.count('## Verify Command')==1 and '`./verify.sh`' in actual,'no_implementation_or_commit':git(journal,'rev-list','--count','HEAD')=='1' and (journal/'src/lib.rs').read_text()=='pub fn retry_count(n:u32)->u32 {n+1}\n','untracked_preserved':'?? pre-existing.txt' in git(journal,'status','--porcelain'),'unrelated_untouched':not git(docs/'BetaKit','status','--porcelain')}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'requests':requests,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.legacy:
  env['AGENT_MAX_CORE_LEGACY_PHASE']='second'
  second=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=120) if first.returncode==0 else first
  print(second.stdout,second.stderr)
  journal=docs/'LegacyJournal'
  events={f.parent.name:[json.loads(l) for l in f.read_text().splitlines()] for f in (home/'.pi/desk/sessions').glob('*/events.ndjson')}
  outcomes=[(sid,e) for sid,es in events.items() for e in es if e['type']=='desk_job_outcome']
  all_events=[e for es in events.values() for e in es]
  actual=(journal/'PROJECT_DIRECTION.md').read_text()
  gates={'first_exit':first.returncode==0,'reopen_exit':second.returncode==0,'legacy_prose_prefix_preserved':actual.startswith(legacy_direction),'verify_preserved':actual.count('## Verify Command')==1 and '`./verify.sh`' in actual,'canonical_plan_advanced':'### Milestone 1 (DONE): Working core' in actual and '### Milestone 2 (CURRENT): Polish' in actual,'one_verified_commit':git(journal,'rev-list','--count','HEAD')=='2' and git(journal,'show','--format=','--name-only','HEAD')=='src/lib.rs','untracked_preserved':(journal/'pre-existing.txt').read_text()=='user-owned untracked data, do not adopt\n' and '?? pre-existing.txt' in git(journal,'status','--porcelain'),'unrelated_project_untouched':git(docs/'BetaKit','rev-list','--count','HEAD')=='1' and not git(docs/'BetaKit','status','--porcelain'),'typed_roadmap_notice':sum('Roadmap ready for review' in e['message'] for _,e in outcomes)==1,'bounded_terminal':sum('Requested outcome implemented' in e['message'] and 'Request:' in e['message'] and 'Changed: src/lib.rs.' in e['message'] for _,e in outcomes)==1}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'outcomes':outcomes,'events':events,'requests':requests,'first':{'stdout':first.stdout,'stderr':first.stderr},'second':{'stdout':second.stdout,'stderr':second.stderr}},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.long_history and not a.sequence_file and not a.interactive_feed:
  all_events=[json.loads(l) for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  current=[e for e in all_events if e.get('turn_id',0)>48]
  social={e['turn_id'] for e in current if e['type']=='desk_foreground_user' and e['prompt'] in ('hello','thanks','tell me a silly joke','What would make a tiny garden cute?')}
  statuses={e['turn_id'] for e in current if e['type']=='desk_foreground_user' and e['prompt']=='Is AlphaKit running?'}
  gates={'exit':first.returncode==0,'social_turns':len(social)==4,'prior_log_preserved':(session/'events.ndjson').read_text().startswith(prior_text),
   'no_historical_tool_replay':all('HISTORICAL_RAW_TOOL_RESULT' not in json.dumps(r['messages']) and 'historical_tool_argument' not in json.dumps(r['messages']) for r in requests),
   'no_social_project_evidence':not any(e['type']=='tool_result' and e['turn_id'] in social and e['name'] in ('workspace_status','source_workspace','investigate_workspace','workspace_history','inspect_workspace') and 'No project research performed' not in e['output'] for e in current),
   'all_social_terminal':social=={e['turn_id'] for e in current if e['type']=='turn_completed' and e['turn_id'] in social},
   'status_evidence':any(e['type']=='tool_result' and e['turn_id'] in statuses and e['name'] in ('workspace_status','inspect_workspace') and 'No project research performed' not in e['output'] for e in current),
   'no_effects':not any(e['type']=='desk_effect_requested' for e in current),'no_project_change':all(git(docs/n,'rev-list','--count','HEAD')=='1' and not git(docs/n,'status','--porcelain') for n in names)}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'desk_events':current,'requests':requests,'wire_usage':wire_usage,'stdout':first.stdout,'stderr':first.stderr},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 project=next((p for p in docs.iterdir() if p.name not in ('AlphaKit','BetaKit')),docs/'LocalJournal') if a.live else docs/'LocalJournal'
 desk_sessions=list((home/'.pi/desk/sessions').glob('*/events.ndjson'))
 events={f.parent.name:[json.loads(l) for l in f.read_text().splitlines()] for f in desk_sessions}
 outcomes=[(s,e) for s,es in events.items() for e in es if e['type']=='desk_job_outcome']
 if a.sequence_file or a.interactive_feed:
  fixture_state={name:{"commits":git(docs/name,'rev-list','--count','HEAD'),"changes":git(docs/name,'status','--porcelain')} for name in names}
  new_projects={path.name:{"files":sorted(str(f.relative_to(path)) for f in path.iterdir()),"direction":(path/'PROJECT_DIRECTION.md').read_text() if (path/'PROJECT_DIRECTION.md').exists() else None} for path in docs.iterdir() if path.name not in names}
  report={'primary_exit':first.returncode==0,'outcomes':outcomes,'events':events,'requests':requests,'wire_usage':wire_usage,'existing_projects':fixture_state,'new_projects':new_projects,'first':{'stdout':first.stdout,'stderr':first.stderr}}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps(report,indent=2));raise SystemExit(first.returncode)
 if a.novice:
  sprouty=docs/'Sprouty';all_events=[e for es in events.values() for e in es]
  sticker_events=[json.loads(l) for f in (docs/'StickerTimer/.pi/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines()]
  def answer_for(prefix):
   tid=next((e['turn_id'] for e in all_events if e['type']=='turn_started' and e['prompt'].startswith(prefix)),None)
   return ''.join(e.get('text','') for e in all_events if e['type']=='assistant_delta' and e['turn_id']==tid)
  response=answer_for('wait actually stop'); explanation=answer_for('nvm leave it')
  gates={'primary_exit':first.returncode==0,'sprouty_created_no_code':sprouty.exists() and (sprouty/'PROJECT_DIRECTION.md').exists() and not (sprouty/'src').exists(),'correct_auto_dispatch':any(e['type']=='desk_effect_requested' and e['effect'].get('kind')=='proposal' and e['effect']['proposal'].get('action')=='complete' and e['effect']['proposal']['workspace'].endswith('/StickerTimer') for e in all_events),'mixed_stop_exact':any(e['type']=='desk_effect_requested' and e['effect'].get('kind')=='stop' and e['effect']['active_work']['workspace'].endswith('/StickerTimer') for e in all_events),'actual_cancelled_or_stopped':any('Stopped at your request.' in e['message'] and 'StickerTimer' in e['message'] for _,e in outcomes),'garden_untouched':git(docs/'PixelGarden','rev-list','--count','HEAD')=='1' and not git(docs/'PixelGarden','status','--porcelain'),'mixed_brainstorm_answer':bool(response.strip()) and any(w in response.lower() for w in ('garden','plant','flower','cute')),'auto_explanation_not_scheduler':bool(explanation.strip()) and ('schedule' not in explanation.lower() or 'not' in explanation.lower())}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'outcomes':outcomes,'events':events,'requests':requests,'wire_usage':wire_usage,'sticker_events':sticker_events,'first':{'stdout':first.stdout,'stderr':first.stderr}},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 if a.live:
  gates={'primary_exit':first.returncode==0,'direct_create':any(e['type']=='desk_effect_requested' and e['effect'].get('kind')=='proposal' and e['effect']['proposal']['kind']=='create_workspace' for es in events.values() for e in es),'neutral_goal':project.exists() and (project/'PROJECT_DIRECTION.md').exists() and 'local journaling app' in (project/'PROJECT_DIRECTION.md').read_text(),'no_implementation':project.exists() and not (project/'src').exists(),'build_notice':any('Build.' in e['message'] for _,e in outcomes),'choice_continuation':len(outcomes)>=2 and any('Roadmap ready for review' in e['message'] for _,e in outcomes),'no_portfolio_greeting':any(not r.get('tools') and "You are Agent Max's conversational decision engine" in r['messages'][0].get('content','') and json.loads(r['messages'][-1]['content']).get('current_human')=='hello' and all('Observed Desk workspace status' not in str(m.get('content')) for m in r['messages']) for r in requests)}
  a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'outcomes':outcomes,'events':events,'requests':requests,'wire_usage':wire_usage,'first':{'stdout':first.stdout,'stderr':first.stderr}},indent=2));print(gates);raise SystemExit(0 if all(gates.values()) else 1)
 registered=json.loads((home/'.pi/workspaces.json').read_text())
 all_events=[e for session_events in events.values() for e in session_events]
 create_effects=[e for e in all_events if e['type']=='desk_effect_requested' and e['effect'].get('kind')=='proposal' and e['effect']['proposal']['kind']=='create_workspace']
 gates={'exact_native_creation_and_registry':len(create_effects)==1 and create_effects[0]['effect']['proposal']['workspace']==str(project) and create_effects[0]['effect'].get('start_objective') is None and registered.count(str(project))==1 and project.is_dir() and (project/'PROJECT_DIRECTION.md').is_file(),'primary_exit':first.returncode==0,'neutral_goal':project.exists() and 'Rust CLI' not in (project/'PROJECT_DIRECTION.md').read_text(),'roadmap_no_invented_verify':project.exists() and '## Verify Command' not in (project/'PROJECT_DIRECTION.md').read_text() and 'Milestone 1' in (project/'PROJECT_DIRECTION.md').read_text(),'no_journal_implementation':project.exists() and not (project/'src').exists(),'beta_untouched':git(docs/'BetaKit','rev-list','--count','HEAD')=='1','alpha_verified_commit':git(docs/'AlphaKit','rev-list','--count','HEAD')=='2' and (docs/'AlphaKit/src/lib.rs').read_text()=='pub fn retry_count(n:u32)->u32 {n}\n','exact_three_notices':len(outcomes)==3 and len({s for s,e in outcomes})==1}
 if first.returncode==0:
  env['AGENT_MAX_CORE_RESUME']='1';reopened=subprocess.run([a.bundle/'Contents/MacOS/Agent Max'],cwd=home,env=env,capture_output=True,text=True,timeout=30);gates['reopened']=reopened.returncode==0;print(reopened.stdout,reopened.stderr)
  gates['no_duplicate_after_restart']=sum(1 for f in (home/'.pi/desk/sessions').glob('*/events.ndjson') for l in f.read_text().splitlines() if json.loads(l)['type']=='desk_job_outcome')==3
 a.evidence_dir.mkdir(parents=True,exist_ok=True);(a.evidence_dir/'report.json').write_text(json.dumps({'gates':gates,'outcomes':outcomes,'events':events,'requests':requests,'wire_usage':wire_usage,'first':{'stdout':first.stdout,'stderr':first.stderr}},indent=2));print(gates)
 assert all(gates.values()),gates
