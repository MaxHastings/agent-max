// Synthetic three-workspace workflow, run in a disposable HOME only.
(async()=>{
  const q=s=>document.querySelector(s), post=msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
  const report={turns:[],clicks:0,phases:[]};
  const names=['AlphaKit','BetaKit','GammaKit'];
  const active=()=>names.filter(n=>q(`[data-ws-path$="/${n}"] .activity-dot`));
  const text=()=>q('#transcript').innerText;
  const idle=()=>q('#btn-cancel').classList.contains('hidden')&&!q('#btn-send').disabled;
  const wait=async(label,condition,ms=120000)=>{const end=Date.now()+ms;while(!condition()){if(Date.now()>end)throw new Error(label);await new Promise(r=>setTimeout(r,50));}};
  const send=async(prompt,label)=>{
    const start=Date.now(),before=active();q('#prompt-input').value=prompt;q('#btn-send').click();report.clicks++;
    await wait(label+' appears',()=>text().includes(prompt.slice(0,22)));
    const visible=Date.now()-start;
    await wait(label+' completed',idle);
    report.turns.push({label,visible_ms:visible,completed_ms:Date.now()-start,active_before:before,active_after:active(),text:text().slice(-3000)});
  };
  const finish=error=>{post({kind:'dogfood_summary',summary:{...report,error}});post({kind:'smoke_result',error});};
  try{
    await wait('Desk ready',()=>q('#workspace-name').textContent==='Desk'&&q('#config-pill').textContent.length>0);
    if(window.multitaskResume){
      await wait('Original conversation restored',()=>text().includes('Unrelated idea:'));
      await send('What happened with the three retry fixes? Which project did I ask you to stop? Briefly tell me what actually happened.','reopen status');
      finish('');return;
    }
    for(const name of names){
      await send(`Run task for ${name}: Fix retry_count in src/lib.rs to return n unchanged for all u32 inputs; preserve the test and do no other edits.`,name+' dispatch');
      await wait(name+' started',()=>active().includes(name));
    }
    await wait('all active',()=>active().length===3);await new Promise(r=>setTimeout(r,500));
    report.phases.push({all_running:active(),at:Date.now()});
    await send('Stop task for BetaKit','changed intent');
    await send('Unrelated idea: I want to design a tiny offline calendar app. What is one interesting direction? Keep it to two sentences.','brainstorm');
    await wait('workers settled',()=>active().length===0);
    report.phases.push({all_settled:active(),at:Date.now()});
    finish('');
  }catch(e){finish(String(e));}
})();
