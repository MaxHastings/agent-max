// Native WKWebView + Rust bridge, with a temporary home and disposable workspaces.
(async()=>{
 const $=id=>document.getElementById(id), post=msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
 const wait=async(name,fn)=>{const deadline=Date.now()+15000;while(!fn()){if(Date.now()>deadline)throw new Error(name);await new Promise(r=>setTimeout(r,50));}};
 const check=(ok,name)=>{if(!ok)throw new Error(name);};
 const snap=async name=>{if(!window.captureScreenshots)return;window.smokeSnapshots||={};post({kind:"smoke_snapshot",name});await wait("snapshot "+name,()=>window.smokeSnapshots[name]===true)};
 try {
   await wait("native workspace registry",()=>document.querySelectorAll(".workspace-item[data-ws-path]").length===22);
   const field=$("prompt-input");
   if(window.interfaceResume){
     await wait("relaunch draft",()=>field.value==="Unsaved fixture draft");
     check($("sidebar").getBoundingClientRect().width===320,"relaunch sidebar width");
     post({kind:"smoke_result",error:""});return;
   }
   const list=$("workspace-list");
   check(list.clientHeight>132 && list.clientHeight===list.scrollHeight,"workspace scroll box");
   $("sidebar-divider").dispatchEvent(new KeyboardEvent("keydown",{key:"End",bubbles:true}));
   check($("sidebar").getBoundingClientRect().width>=320,"sidebar resize");
   $("sidebar-divider").dispatchEvent(new MouseEvent("dblclick",{bubbles:true}));
   $("sidebar-divider").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowRight",bubbles:true}));
   for(let i=0;i<4;i++)$("sidebar-divider").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowRight",bubbles:true}));
   $("sidebar-divider").dispatchEvent(new KeyboardEvent("keydown",{key:"Home",bubbles:true}));
   // Exact 320 width via drag.
   const d=$("sidebar-divider"),x=d.getBoundingClientRect().left+6;
   for(const [type,clientX] of [["pointerdown",x],["pointermove",x+140],["pointerup",x+140]])d.dispatchEvent(new PointerEvent(type,{pointerId:40,pointerType:"mouse",button:0,buttons:type==="pointerup"?0:1,clientX,clientY:150,bubbles:true,cancelable:true}));
   check(Math.abs($("sidebar").getBoundingClientRect().width-320)<2,"drag to 320");
   $("btn-settings").click();
   await wait("settings",()=>!$("settings-modal").classList.contains("hidden"));
   check($("app").inert,"settings background inert");
   await snap("settings");
   $("btn-settings-close").click();
   check(!$("app").inert,"settings close");
   $("tab-review").click();$("btn-review-refresh").click();
   await wait("real git diff",()=>document.querySelectorAll("#review-files button").length>=12);
   document.querySelector('#review-files button:last-child').click();
   check(document.activeElement.hasAttribute("data-toggle-card"),"review file navigation");
   await snap("review");
   $("tab-files").click();
   await wait("real file tree",()=>document.querySelector('[data-file-path="file-00.txt"]'));
   document.querySelector('[data-file-path="file-00.txt"]').click();
   await wait("real file viewer",()=>$("files-viewer-body").textContent.includes("edited fixture"));
   await snap("files");
   $("tab-chat").click();$("btn-direction").click();
   await wait("direction",()=>$("direction-input").value.includes("Preserve this fixture"));
   $("btn-direction-close").click();
   const small=field.getBoundingClientRect().height;
   field.value="Draft\n".repeat(10);field.dispatchEvent(new Event("input"));
   check(field.getBoundingClientRect().height>small,"growing input");
   field.value="Unsaved fixture draft";field.dispatchEvent(new Event("input"));
   await new Promise(r=>setTimeout(r,550));
   post({kind:"smoke_resize"});await wait("narrow",()=>window.innerWidth<=800);
   check($("btn-send").getBoundingClientRect().right<=window.innerWidth,"narrow send");
   await snap("narrow");
   post({kind:"smoke_result",error:""});
 }catch(e){post({kind:"smoke_result",error:String(e)+" "+e.stack})}
})();
