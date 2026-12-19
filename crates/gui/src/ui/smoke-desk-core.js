// Actual native Desk route, including foreground interpretation and off-thread outcome.
(async()=>{
  const q=s=>document.querySelector(s),post=m=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(m));
  const text=()=>q('#transcript').innerText, idle=()=>q('#btn-cancel').classList.contains('hidden')&&!q('#btn-send').disabled;
  const wait=async(label,ready)=>{const end=Date.now()+(window.coreLive?180000:45000);while(!ready()){if(Date.now()>end)throw Error(label+': '+text().slice(-500));await new Promise(r=>setTimeout(r,50));}};
  const send=async(p,checkProgress=false)=>{q('#prompt-input').value=p;q('#btn-send').click();await wait('prompt '+p,()=>text().includes(p));
    if(checkProgress){
      const activity=()=>!q('#live-activity').classList.contains('hidden')&&q('#live-activity-text').textContent;
      await wait('truthful reading phase',()=>activity()==='Reading your message…');
      await wait('truthful checking phase',()=>activity()==='Checking your request…');
    }
    await wait('idle '+p,idle);
    if(checkProgress&& !q('#live-activity').classList.contains('hidden'))await wait('transient status cleared',()=>q('#live-activity').classList.contains('hidden'));
  };
  const noCards=()=>!q('[data-action="desk-approve"]');
  const createdAck=name=>text().includes("I've created "+name+". It's ready for us to work on.");
  const running=n=>q('[data-ws-path$="/'+n+'"] .activity-dot');
  try {
    await wait('Desk ready',()=>q('#workspace-name').textContent==='Desk'&&(window.coreLive?q('#config-pill').textContent.length>0:q('#config-pill').textContent==='core-fixture'));
    if(window.coreFeed){
      for(let i=0;;i++){
        let step=null;
        while(step==null){
          window.coreNext=null;post({kind:'qa_poll',index:i});
          await new Promise(r=>setTimeout(r,150));step=window.coreNext;
        }
        if(step.done){post({kind:'smoke_result',error:''});return;}
        if(typeof step==='string'||step.prompt)await send(typeof step==='string'?step:step.prompt,Boolean(step.checkProgress));
        if(step.waitText)await wait('observation '+step.waitText,()=>text().split(step.waitText).length-1>=(step.waitOccurrences||1));
        if(step.waitRunning)await wait('running '+step.waitRunning,()=>running(step.waitRunning));
        if(step.waitStopped)await wait('stopped '+step.waitStopped,()=>!running(step.waitStopped));
        if(step.checkTerminalDetails){
          const details=[...document.querySelectorAll('.desk-terminal')];
          if(details.length!==2||details.some(row=>row.open||!row.querySelector('[data-action="reveal-desk-file"][data-path="src/lib.rs"]')))throw Error('native terminal details or scoped reveal link missing');
          if(details.some(row=>!row.querySelector('.desk-terminal-detail').textContent.includes('Request:')))throw Error('durable request detail unavailable');
        }
        post({kind:'qa_observed',index:i,transcript:text(),running:[...document.querySelectorAll('[data-ws-path]')].filter(e=>e.querySelector('.activity-dot')).map(e=>e.dataset.wsPath)});
        if(!noCards())throw Error('unexpected routine approval card');
      }
    }
    if(Array.isArray(window.coreSequence)){
      let trustedJob=null;
      for(const step of window.coreSequence){
        if(typeof step==='object'&&step.trustedDecision){
          const selector='[data-action="trusted-check-'+step.trustedDecision+'"]';
          await wait('exact inline trusted-check control',()=>q(selector));
          trustedJob=q(selector).dataset.jobId;
          q(selector).click();
          await wait('trusted-check control consumed',()=>!q(selector));
        }
        if(typeof step==='object'&&step.repeatTrustedDecision){
          if(!trustedJob)throw Error('no prior trusted check id');
          post({kind:'trusted_check_decision',job_id:trustedJob,approved:true});
          await wait('stale trusted-check click refused',()=>q('#status-text').textContent.includes('no longer pending'));
        }
        if(typeof step==='string'||step.prompt)await send(typeof step==='string'?step:step.prompt);
        if(step.waitText)await wait('observation '+step.waitText,()=>text().split(step.waitText).length-1>=(step.waitOccurrences||1));
        if(step.waitRunning)await wait('running '+step.waitRunning,()=>running(step.waitRunning));
        if(step.waitStopped)await wait('stopped '+step.waitStopped,()=>!running(step.waitStopped));
        if(!noCards())throw Error('unexpected routine approval card');
      }
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreLegacy==='reverify'){
      await send('Fix the agreed LegacyJournal retry bug');
      await wait('verified original fix',()=>text().includes('Local check passed.')&&!running('LegacyJournal'));
      await send('Organize LegacyJournal direction');
      await wait('new typed roadmap',()=>text().includes('Roadmap ready for review')&&!running('LegacyJournal'));
      await send('Save that roadmap');
      await wait('legacy direction saved',()=>text().includes('Roadmap saved with the existing trusted Verify command'));
      await send('Review current LegacyJournal milestone');
      await wait('advance proposed against stale check',()=>text().includes('Milestone ready for transition review')&&!running('LegacyJournal'));
      await send('Advance that milestone');
      await wait('actual reverify and advance receipt',()=>text().includes('Saved verification passed; milestone advanced')&&!running('LegacyJournal'));
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreLegacy==='workspace'){
      q('[data-ws-path$="/LegacyJournal"]').click();
      await wait('legacy workspace',()=>q('#workspace-name').textContent==='LegacyJournal'&&!q('#btn-build').disabled);
      q('#btn-build').click();
      await wait('typed roadmap card',()=>q('[data-action="accept"]')&&text().includes('Project roadmap')&&idle());
      q('[data-action="accept"]').click();
      await wait('native roadmap saved',()=>q('#milestone-pill').innerText.includes('Working core'));
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreLegacy==='first'){
      await send('Plan LegacyJournal before any implementation');
      await wait('legacy typed roadmap result',()=>text().includes('LegacyJournal: Build. Roadmap ready for review')&&!running('LegacyJournal'));
      if(!noCards())throw Error('legacy roadmap generated routine approval card');
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreLegacy==='second'){
      await wait('legacy result survives reopen',()=>text().includes('LegacyJournal: Build. Roadmap ready for review'));
      await send('Save that roadmap');
      await wait('existing verify retained',()=>text().includes('Roadmap saved with the existing trusted Verify command'));
      await send('Fix the agreed LegacyJournal retry bug');
      await wait('legacy scoped work verified terminal',()=>text().includes('Local check passed.')&&!running('LegacyJournal'));
      await send('Review current LegacyJournal milestone');
      await wait('typed milestone review',()=>text().includes('Milestone ready for transition review')&&!running('LegacyJournal'));
      await send('Advance that milestone');
      await wait('milestone transition recorded',()=>text().includes('Milestone advanced; previous Direction and Verify preserved'));
      if(!noCards())throw Error('legacy transition generated routine approval card');
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreResume){
      await wait('replayed outcome',()=>text().includes('All agreed milestones are marked done'));
      if((text().match(/All agreed milestones are marked done/g)||[]).length!==1)throw Error('duplicated Auto outcome on restart');
      post({kind:'smoke_result',error:''});return;
    }
    if(window.coreNovice){
      await send('omg a plant that grows when i finish homework!! can u make a folder for that i wanna call it Sprouty but dont start coding yet');
      await wait('novice workspace created',()=>q('[data-ws-path$="/Sprouty"]')&&createdAck('Sprouty'));
      if(!noCards())throw Error('novice create approval');
      await send('ok got the direction thing fixed. can u start auto for StickerTimer now? still dont want the garden touched');
      await wait('novice auto runs exact StickerTimer',()=>running('StickerTimer'));
      if(running('PixelGarden')||!noCards())throw Error('wrong target or approval');
      await send('wait actually stop StickerTimer for now lol i wanna think about PixelGarden instead. what would make the garden cute');
      await wait('mixed request exact Stop receipt',()=>text().includes('StickerTimer: Stop requested'));
      await wait('targeted Auto stopped',()=>!running('StickerTimer')&&text().includes('Stopped at your request.'));
      if(running('PixelGarden')||!noCards())throw Error('garden changed or approval');
      await send('nvm leave it for now. whats the auto thing even do? do u just decide stuff for me');
      if(!noCards()||running('StickerTimer')||running('PixelGarden'))throw Error('explanation changed work');
      post({kind:'smoke_result',error:''});return;
    }
    await send('hello');
    if(text().includes('AlphaKit')||text().includes('recovery'))throw Error('greeting leaked portfolio');
    await send('I want to create a new workspace');
    await send('idk lets brain storm');
    await send('a local journaling app');
    if(!window.coreLive)await send('yes');
    if(window.coreLive){
      if(!noCards())throw Error('selected idea generated an approval card');
      const newProject=()=>[...document.querySelectorAll('[data-ws-path]')].find(e=>!['alphakit','betakit','desk'].includes(e.dataset.wsPath.split('/').at(-1).toLowerCase()));
      await wait('selected idea created without approval',()=>newProject()&&createdAck(newProject().dataset.wsPath.split('/').at(-1)));
      const name=newProject().dataset.wsPath.split('/').at(-1);
      await send('Could we start Build '+name+'?');
      await wait('Build outcome',()=>text().includes(name+': Build.')&&!running(name));
      if(!noCards())throw Error('Build requested redundant approval');
      const notice=[...document.querySelectorAll('.desk-outcome')].map(e=>e.innerText).find(t=>t.includes(name+': Build.'));
      const choices=[...(notice||'').matchAll(/Options: ([^—]+) — /g)].map(m=>m[1].trim());
      if(choices.length){
        await send(choices.map(label=>label.match(/^Option ([A-Za-z])(?:[:. )]|$)/i)?.[1]||label).join('; '));
        await wait('real choice continuation',()=>text().includes('continuing the selected choices')&&text().includes('Roadmap ready for review')&&!running(name));
        if(!noCards())throw Error('Choice created redundant Desk card');
      }
      post({kind:'smoke_result',error:''});return;
    }
    await wait('created without approval',()=>q('[data-ws-path$="/LocalJournal"]')&&createdAck('LocalJournal'));
    if(!noCards())throw Error('creation requested redundant approval');
    await send('Could we start Build LocalJournal?');
    await wait('Build active',()=>running('LocalJournal'));
    const original=q('.thread-row.active .thread-item').dataset.sid;
    q('#btn-new-session').click();
    await wait('new conversation',()=>q('.thread-row.active .thread-item')?.dataset.sid!==original&&text()==='');
    await send('A different idea: offline calendar.');
    await wait('Build settled',()=>!running('LocalJournal'));
    if(text().includes('waiting for a product decision'))throw Error('outcome leaked into different thread');
    q('.thread-item[data-sid="'+original+'"]').click();
    await wait('originating decision delivered',()=>text().includes('waiting for a product decision')&&text().includes('GUI — Visual journal')&&text().includes('CLI — Terminal interface'));
    await send('GUI');
    await wait('same worker roadmap returned',()=>text().includes('Roadmap ready for review')&&!running('LocalJournal'));
    if(!noCards())throw Error('creative choice caused redundant approval');
    await send('Save that roadmap');
    await wait('roadmap saved without new command',()=>text().includes('Roadmap saved. Choose a trusted Verify Command'));
    await send('Please start Auto AlphaKit');
    if(running('BetaKit')||!noCards())throw Error('wrong target authorized or approval clutter');
    await send("Please don't start Auto AlphaKit");
    if(running('AlphaKit')||!noCards())throw Error('negative intent authorized or approval clutter');
    await send('Status on AlphaKit?');
    if(running('AlphaKit')||!noCards())throw Error('status caused action');
    await send('Start Auto AlphaKit');
    await wait('Auto running',()=>running('AlphaKit'));
    await wait('Auto final outcome',()=>text().includes('All agreed milestones are marked done')&&!running('AlphaKit'));
    if((text().match(/All agreed milestones are marked done/g)||[]).length!==1||!text().includes('1 verified implementation step(s)'))throw Error('bad Auto outcome');
    if(!noCards())throw Error('redundant approvals');
    post({kind:'smoke_result',error:''});
  }catch(e){post({kind:'smoke_result',error:String(e)});}
})();
