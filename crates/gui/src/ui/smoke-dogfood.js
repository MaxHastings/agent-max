// Real-model rehearsal, run only by scripts/dogfood-qwen.py in an isolated profile.
(async()=>{
  const post=msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
  const q=s=>document.querySelector(s);
  const summary={clicks:0,workspace_switches:0,creative_approvals:0,redundant_read_approvals:0,stages:[]};
  const click=s=>{const node=q(s);if(!node)throw new Error("Missing "+s);summary.clicks++;node.click();};
  const wait=async(label,ready,ms=60000)=>{
    const end=Date.now()+ms;while(!ready()){if(Date.now()>end)throw new Error(label);await new Promise(r=>setTimeout(r,100));}
  };
  const idle=()=>q("#btn-cancel").classList.contains("hidden")&&!q("#btn-send").disabled;
  const text=()=>q("#transcript").innerText;
  const send=async(prompt,label)=>{
    q("#prompt-input").value=prompt;click("#btn-send");
    await wait(label+" started",()=>text().includes(prompt.slice(0,40)));
    await wait(label+" complete",idle);
  };
  const desk=async()=>{click("#btn-desk");summary.workspace_switches++;await wait("Desk",()=>q("#workspace-name").textContent==="Desk");};
  const workspace=async()=>{click('[data-ws-path$="/retry-kit"]');summary.workspace_switches++;await wait("retry-kit",()=>q("#workspace-name").textContent==="retry-kit");};
  const record=(stage,detail)=>summary.stages.push({stage,detail});
  const finish=err=>{post({kind:"dogfood_summary",summary:{...summary,error:err}});post({kind:"smoke_result",error:err});};
  try{
    await wait("Desk first launch",()=>q("#workspace-name").textContent==="Desk"&&q("#config-pill").textContent.includes("qwen"));
    if(window.dogfoodResume){
      await wait("Restored exact conversation",()=>text().includes("I want reliability before adding features"));
      record("resume","Original Desk conversation restored after process relaunch.");
      finish("");return;
    }
    await send("I want reliability before adding features. This tiny retry-kit Rust library should have predictable retry accounting. What direction makes sense? Brainstorm only; no edits.","brainstorm");
    record("brainstorm",text().slice(-1600));
    await workspace();
    click("#btn-build");
    await wait("Build returned",()=>idle()&&(q("#decision-host .decision-card")||q(".proposal [data-action=accept]")||text().includes("Build")));
    for(let n=0;n<2&&q("#dc-continue");n++){
      // The fixture's operator knows its intended contract. Never mechanically
      // choose a model's first option: the model may present them in either order.
      const old=q("#decision-host .dc-question")?.textContent;
      click("#dc-custom-toggle");
      q("#dc-custom-input").value="Preserve the existing test as the specification: retry_count returns max_attempts unchanged, including zero and u32::MAX. Fix the implementation, keep the library minimal, add focused boundary tests and use only cargo test; no new dependencies or API.";
      q("#dc-custom-input").dispatchEvent(new Event("input",{bubbles:true}));
      click("#dc-continue");summary.creative_approvals++;
      await wait("Decision follow-up",()=>!q("#dc-continue")||q("#decision-host .dc-question")?.textContent!==old||!idle());
      if(!idle())await wait("Decision follow-up complete",idle);
    }
    await wait("Roadmap proposal",()=>[...document.querySelectorAll(".proposal")].some(p=>p.innerText.includes("Approve project direction"))&&idle());
    const roadmap=[...document.querySelectorAll(".proposal")].find(p=>p.innerText.includes("Approve project direction"));
    const doc=roadmap.innerText;
    if(!doc.includes("## Goal")||!doc.includes("## Verify Command")||!doc.includes("## Milestones")||!doc.includes("cargo test"))throw new Error("Roadmap lacked explicit safe test gate");
    // Do not silently approve reversing the user's explicitly chosen test contract.
    if(/(?:change|correct|rewrite|update) (?:the |existing )?test to expect (?:total attempts|4|`?max_attempts \+ 1)/i.test(doc))throw new Error("Roadmap rejected the operator's existing test contract");
    // Approve only an exact cargo test command, not an arbitrary shell.
    // Mirror protocol::task_scope::verify_command: first nonempty line, or a
    // complete fenced command; prose after a single-line command is not executed.
    const section=doc.split("## Verify Command",2)[1].split("##",1)[0].trim().split("\n").map(x=>x.trim());
    const first=section.findIndex(x=>x.length>0);
    let gate=section[first]||"";
    if(gate.startsWith("```")){const end=section.findIndex((x,i)=>i>first&&x.startsWith("```"));gate=end<0?"":section.slice(first+1,end).join("\n");}
    else gate=gate.replace(/^`+|`+$/g,"").trim();
    if(!/^cargo test(?: --(?:workspace|all-targets|quiet|lib|offline))*$/.test(gate))throw new Error("Unexpected Verify Command; not approved: "+gate);
    const accept=roadmap.querySelector('[data-action="accept"]');if(!accept)throw new Error("Roadmap approval unavailable");
    summary.clicks++;summary.creative_approvals++;accept.click();
    await wait("Direction saved",()=>q("#status-text").textContent.includes("Approved roadmap saved"));
    record("direction",doc.slice(0,1600));
    await desk();
    q("#prompt-input").value="Investigate retry-kit retry count off-by-one";
    click("#btn-send");
    await wait("Direct review sent",()=>text().includes("You can keep chatting here"));
    const direct=[...document.querySelectorAll(".desk-proposal")].at(-1);
    if(direct?.querySelector('[data-action="desk-approve"]')){summary.redundant_read_approvals++;throw new Error("Read-only command asked twice");}
    await wait("Background review complete",()=>!q('[data-ws-path$="/retry-kit"] .activity-dot'));
    if(q("#workspace-name").textContent!=="Desk")throw new Error("Dispatch stole Desk focus");
    record("dispatch","One direct read-only review. Stayed in Desk; no redundant approval.");
    await workspace();
    const proposals=[...document.querySelectorAll(".proposal")].filter(p=>p.querySelector('[data-action="accept"]'));
    const fix=proposals.at(-1);
    if(!fix)throw new Error("Maintain found no actionable proposal");
    const proposed=fix.innerText;
    record("maintain",proposed.slice(0,1600));
    if(!/retry|attempt|off.by.one/i.test(proposed)||/push|deploy|outside|delete|install/i.test(proposed))throw new Error("Proposal not scoped to the synthetic retry defect; not approved");
    const before=text().length;
    summary.clicks++;summary.creative_approvals++;fix.querySelector('[data-action="accept"]').click();
    await wait("Task started",()=>!idle()||text().length>before+20);
    await wait("Task finished",()=>idle()&&text().includes("verify"));
    record("task",text().slice(-2000));
    await desk();
    await send("Challenge the previous recommendation: did the retry-kit task actually pass its saved Verify Command? Inspect real evidence; do not claim success from a dispatch receipt.","challenge");
    record("challenge",text().slice(-2200));
    finish("");
  }catch(e){finish(String(e));}
})();
