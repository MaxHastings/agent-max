(async()=>{
  const send=error=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify({kind:"smoke_result",error}));
  try{
    const find=id=>document.getElementById(id);
    const deadline=Date.now()+12000;
    while(find("workspace-name").textContent!=="Desk"||find("config-pill").textContent!=="first-launch-fixture"){
      if(Date.now()>deadline)throw new Error("Desk-first startup did not finish");
      await new Promise(r=>setTimeout(r,50));
    }
    if(find("desk-empty").classList.contains("hidden"))throw new Error("Desk empty state missing");
    if(!find("workspace-tabs").classList.contains("hidden"))throw new Error("Repo navigation visible in Desk");
    if(getComputedStyle(find("btn-send")).display==="none")throw new Error("Direct chat not accessible");
    send("");
  }catch(e){send(String(e));}
})();
