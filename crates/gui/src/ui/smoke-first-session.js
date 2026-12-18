// First-session replay of Max's observed friction. Real WKWebView; host supplies
// either scripted provider (deterministic behavior) or actual local Qwen.
(async()=>{
  const q=s=>document.querySelector(s),post=msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
  const report={stages:[],clicks:0,unnecessary_read_approvals:0};
  const click=s=>{const e=q(s);if(!e)throw new Error('Missing '+s);report.clicks++;e.click();};
  const idle=()=>q('#btn-cancel').classList.contains('hidden')&&!q('#btn-send').disabled;
  const text=()=>q('#transcript').innerText;
  const wait=async(label,ready,ms=90000)=>{const end=Date.now()+ms;while(!ready()){if(Date.now()>end)throw new Error(label);await new Promise(r=>setTimeout(r,100));}};
  const send=async(value,label)=>{q('#prompt-input').value=value;click('#btn-send');await wait(label+' started',()=>text().includes(value.slice(0,28)));await wait(label+' complete',idle);};
  const pending=()=>[...document.querySelectorAll('.desk-proposal')].filter(r=>r.querySelector('[data-action=desk-approve]'));
  const record=(stage)=>report.stages.push({stage,visible:text().slice(-2500)});
  const finish=error=>{post({kind:'dogfood_summary',summary:{...report,error}});post({kind:'smoke_result',error});};
  try{
    await wait('Desk first launch',()=>q('#workspace-name').textContent==='Desk'&&q('#config-pill').textContent.length>0);
    click('#btn-settings');await wait('provider settings',()=>q('#settings-base-url').value&&q('#settings-model').value);
    if(!q('#settings-base-url').value.startsWith('http'))throw new Error('Provider endpoint absent');
    click('#btn-settings-save');record('settings');
    await send('hey man','greeting');record('greeting');
    if(window.statusOnly){
      await send('Maintain AnotherChessEngine33','chess review dispatch');await wait('chess work finished',()=>!q('[data-ws-path$=\"/AnotherChessEngine33\"] .activity-dot'));
      await send('what happened with the chess engine?','held-out chess status');record('held-out chess status');
      if(pending().length)throw new Error('Status query requested approval');finish('');return;
    }
    await send('how about the agentic harness stuff','direction');record('direction');
    await send('did you see v0.4.0 came out?','release');record('release');
    await send('can you read the recent code changes?','source review');record('source review');
    if(pending().length){report.unnecessary_read_approvals+=pending().length;throw new Error('Read-only question requested approval');}
    // Establish an actual linked read-only run, no artificial history receipt.
    await send('Maintain AnotherChessEngine33','chess review dispatch');await wait('chess work finished',()=>!q('[data-ws-path$="/AnotherChessEngine33"] .activity-dot'));record('chess run');
    await send("how's that chess project?",'chess status');record('chess status');
    if(pending().length){report.unnecessary_read_approvals+=pending().length;throw new Error('Status query requested approval');}
    await send('can you set up a task for AgenticSoftwareHarness: Fix sidebar_width in src/sidebar.rs to clamp current + delta between 180 and 420, preserve tests, no network or other files.','task dispatch');
    await wait('actual dispatch receipt',()=>text().includes('Dispatched Task to AgenticSoftwareHarness'));await wait('receipt turn complete',idle);await wait('task running',()=>q('[data-ws-path$="/AgenticSoftwareHarness"] .activity-dot'));record('task dispatch');
    if(pending().length)throw new Error('Explicit Task request required an unnecessary approval');
    const wasBusy=!!q('[data-ws-path$="/AgenticSoftwareHarness"] .activity-dot');
    await send('keep the roadmap in sync too','direction while busy');
    await wait('queued direction receipt',()=>text().includes('Approved and queued: Direction'));await wait('direction receipt complete',idle);report.direction_approved_while_busy=wasBusy;record('direction approval');
    if(pending().length)throw new Error('Explicit Direction follow-up required an unnecessary approval');
    await wait('task finished',()=>!q('[data-ws-path$="/AgenticSoftwareHarness"] .activity-dot'));await wait('queued Direction applied',()=>text().includes('Direction saved to PROJECT_DIRECTION.md'));record('task outcome');
    await send('maybe its a bug inside agent max? why would direction approval say Workspace is busy? Read the actual current fixture code and explain without editing.','diagnosis');record('diagnosis');
    if(pending().length){report.unnecessary_read_approvals+=pending().length;throw new Error('Diagnosis requested an editing approval');}
    finish('');
  }catch(e){finish(String(e));}
})();
