// Isolated packaged test for conversational project creation and confirmation.
(async()=>{
  const q=s=>document.querySelector(s),post=msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
  const wait=async(label,ready)=>{const end=Date.now()+20000;while(!ready()){if(Date.now()>end)throw new Error(label);await new Promise(r=>setTimeout(r,50));}};
  const idle=()=>q('#btn-cancel').classList.contains('hidden')&&!q('#btn-send').disabled;
  const text=()=>q('#transcript').innerText;
  const send=async value=>{q('#prompt-input').value=value;q('#btn-send').click();await wait('prompt starts '+value,()=>text().includes(value));await wait('turn completes '+value,idle);};
  try{
    await wait('Desk',()=>q('#workspace-name').textContent==='Desk'&&q('#config-pill').textContent==='create-fixture');
    if(window.createResume){
      await wait('persistent workspace and conversation',()=>q('[data-ws-path$="/New Language"]')&&text().includes('Created and registered')&&text().includes('go ahead')&&q('.desk-reaction')?.textContent==='❤️');
      post({kind:'smoke_result',error:''});return;
    }
    await send('I want to create a programming language called New Language');
    await wait('proposal',()=>q('.desk-action')&&q('.desk-action').innerText.includes('Create new workspace')&&q('.desk-action').innerText.includes('/Documents/New Language'));
    if(q('[data-ws-path$="/New Language"]'))throw new Error('Created before approval');
    if(q('.desk-action .decision-card'))throw new Error('Desk is not a workspace decision card');
    await send('go ahead');
    await wait('workspace registered',()=>q('[data-ws-path$="/New Language"]')&&text().includes('Created and registered'));
    if(q('#workspace-name').textContent!=='Desk')throw new Error('Creation stole focus');
    await wait('optional Build completed',()=>!q('[data-ws-path$="/New Language"] .activity-dot'));
    if(document.querySelectorAll('.desk-action [data-action="desk-approve"]').length!==0)throw new Error('Duplicate approval');
    await send('Try duplicate folder');await wait('collision rejected',()=>text().includes('Destination rejected'));
    await send('Try traversal');await wait('traversal rejected',()=>text().includes('Destination rejected'));
    await send('Try symlink');await wait('symlink rejected',()=>text().includes('Destination rejected'));
    if(document.querySelectorAll('.desk-action').length!==1)throw new Error('Invalid creates made proposals');
    await send('Offer two alternatives');
    await wait('two unresolved alternatives',()=>document.querySelectorAll('.desk-action [data-action=desk-approve]').length===2);
    await send('yes');await wait('ambiguous confirmation did not authorize',()=>text().includes('Which pending proposal'));
    if(document.querySelectorAll('.desk-action [data-action=desk-approve]').length!==2)throw new Error('Ambiguous confirmation authorized');
    await send('Thanks, Agent Max');
    await wait('exact attached emoji reaction',()=>[...document.querySelectorAll('.row.prompt')].some(row=>row.innerText.includes('Thanks, Agent Max')&&row.querySelector('.desk-reaction')?.textContent==='❤️'));
    if(document.querySelectorAll('.desk-action [data-action=desk-approve]').length!==2)throw new Error('Reaction authorized an action');
    post({kind:'smoke_result',error:''});
  }catch(e){post({kind:'smoke_result',error:String(e)});}
})();
