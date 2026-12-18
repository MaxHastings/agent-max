// Actual app launch from a prior durable queued Direction receipt.
(async()=>{
  const post=o=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(o));
  const deadline=Date.now()+20000;
  while(Date.now()<deadline){
    const text=document.querySelector('#transcript').innerText;
    if(text.includes('Direction saved to PROJECT_DIRECTION.md')||text.includes('Not saved: Direction changed. Review again.')){
      post({kind:'smoke_result',error:''});return;
    }
    await new Promise(r=>setTimeout(r,100));
  }
  post({kind:'smoke_result',error:'Queued Direction receipt did not appear after restart'});
})();
