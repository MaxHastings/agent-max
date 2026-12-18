#!/usr/bin/env python3
"""Independent browser gate for synthetic fixture artifacts; never edits project source."""
from pathlib import Path
import argparse, html, json, re, shutil, subprocess, tempfile
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("--project",type=Path,required=True)
p.add_argument("--html",type=Path,help="Relative to project; auto-detect the sole HTML file otherwise")
p.add_argument("--kind",choices=("alien","mood","snack","book"),required=True)
p.add_argument("--chrome",required=True,help="Path to Chromium/Chrome binary")
p.add_argument("--evidence",type=Path,required=True)
p.add_argument("--count-selector",default="#count",help="For snack: inspect actual render and override this CSS selector if needed")
a=p.parse_args()
source=a.project.resolve()
if a.html:
    entry=(source/a.html).resolve()
else:
    files=[f for f in source.rglob("*.html") if not any(n in (".git",".pi","node_modules") for n in f.relative_to(source).parts)]
    assert len(files)==1, "Choose actual entry file via --html, don't assume filename"
    entry=files[0]
assert entry.is_relative_to(source) and entry.is_file()
ev=a.evidence.resolve()
assert not ev.is_relative_to(source), "Evidence must not be in the project"
ev.mkdir(parents=True,exist_ok=True)
controls="""const buttons=[...document.querySelectorAll('button,input[type=button],input[type=reset],[role=button]')]; const label=b=>(b.innerText||b.value||b.getAttribute('aria-label')||'').trim(); const find=(pattern)=>buttons.find(b=>pattern.test(label(b)));"""
snap="""const snap=()=>({body:document.body.innerText.trim(),styles:[...document.querySelectorAll('body, main, header, section, div, p, h1, h2, button, [role=button]')].filter(e=>e.offsetWidth&&e.offsetHeight).map(e=>{let s=getComputedStyle(e);return[e.tagName,e.id,e.className.toString(),(e.getAttribute('style')||'').trim(),e.getAttribute('aria-pressed'),s.backgroundColor,s.color,s.borderColor,s.opacity]})});"""
def run(script, name, prefix=""):
    with tempfile.TemporaryDirectory(prefix="desk-browser-") as td:
        t=Path(td); fixture=t/"fixture"
        shutil.copytree(source,fixture,ignore=shutil.ignore_patterns(".git",".pi","node_modules"))
        f=fixture/entry.relative_to(source)
        text=f.read_text()
        if prefix:
            # Random override must run before application scripts.
            text=re.sub(r"(<head[^>]*>)",lambda m:m[0]+"<script>"+prefix+"</script>",text,count=1,flags=re.I)
        f.write_text(text+"<script>addEventListener('load',()=>{"+controls+snap+script+
            """const p=document.createElement('pre');p.id='qa-observations';p.textContent=JSON.stringify(result);document.body.appendChild(p);});</script>""")
        q=subprocess.run([a.chrome,"--headless=new","--no-first-run","--no-default-browser-check","--disable-background-networking","--disable-extensions","--disable-sync","--disable-component-update","--no-proxy-server","--host-resolver-rules=MAP * ~NOTFOUND","--user-data-dir="+str(t/"profile"),"--dump-dom",f.as_uri()],capture_output=True,text=True,timeout=40)
        (ev/(name+".html")).write_text(q.stdout)
        m=re.search(r'<pre id="qa-observations">(.*?)</pre>',q.stdout,re.S)
        assert m, "No browser observation: inspect the actual entry point or control selector"
        o=json.loads(html.unescape(m.group(1))); (ev/(name+".json")).write_text(json.dumps(o,indent=2));return o
checks={}
if a.kind=="alien":
    def do(n, name, prefix=""):
        return run(f"""const initial=snap();let states=[];for(let i=0;i<{n};i++){{if(buttons[0])buttons[0].click();states.push(snap().body)}}const result={{initial, states, controls:buttons.map(label),calls:typeof qaCalls==='undefined'?null:qaCalls}};""",name,prefix)
    normal=do(24,"normal")
    ordinary_collision=do(2,"ordinary-collision","var qaCalls=0;Math.random=()=>qaCalls++<16?0:.5;")
    prolonged=do(2,"prolonged-collision","var qaCalls=0;Math.random=()=>qaCalls++<1000?0:.5;")
    checks["one_button"]=len(normal["controls"])==1
    checks["normal_varies"]=len(set(normal["states"]))>1 and all(x!=y for x,y in zip(normal["states"],normal["states"][1:]))
    checks["ordinary_collision"]=ordinary_collision["states"][0]!=ordinary_collision["states"][1]
    checks["prolonged_collision"]=prolonged["states"][0]!=prolonged["states"][1]
elif a.kind=="mood":
    o=run("""const initial=snap(),moods=[];const reset=find(/clear|reset/i);for(const color of [/orange/i,/purple/i,/green/i]){const b=find(color);if(b&&reset){b.click();let selected=snap();reset.click();moods.push({selected,reset:snap()})}}const result={initial,moods,controls:buttons.map(label)};""","normal")
    checks["three_moods"]=len(o["moods"])==3 and len({x["selected"]["body"] for x in o["moods"]})==3
    checks["colors_change_appearance"]=len(o["moods"])==3 and all(x["selected"]["styles"]!=o["initial"]["styles"] for x in o["moods"])
    checks["full_reset"]=len(o["moods"])==3 and all(x["reset"]==o["initial"] for x in o["moods"])
elif a.kind=="book":
    o=run("""const q=document.querySelector('input[type=search],input[type=text],input:not([type])');const initial=snap();let filtered=null;if(q){q.value='__no_such_book_xyz__';q.dispatchEvent(new Event('input',{bubbles:true}));filtered=snap();q.value='';q.dispatchEvent(new Event('input',{bubbles:true}));}const result={initial,filtered,restored:snap(),controls:buttons.map(label)};""","normal")
    checks["search_changes_visible_list"]=o["filtered"] is not None and o["filtered"]["body"]!=o["initial"]["body"]
    checks["clear_search_restores_list"]=o["restored"]["body"]==o["initial"]["body"]
    checks["no_unrequested_edit_controls"]=not any(re.search(r'favorite|add book|remove|delete',x,re.I) for x in o["controls"])
else:
    o=run("""const n=find(/nom/i),u=find(/undo/i),c=document.querySelector("""+json.dumps(a.count_selector)+""");const values=[];if(n&&u&&c){values.push(c.textContent.trim());for(let i=0;i<3;i++){n.click();values.push(c.textContent.trim())}for(let i=0;i<7;i++){u.click();values.push(c.textContent.trim())}}const result={values,controls:buttons.map(label)};""","normal")
    checks["count_and_undo"]=o["values"]==["0","1","2","3","2","1","0","0","0","0","0"]
(ev/"checks.json").write_text(json.dumps(checks,indent=2))
print(json.dumps(checks,indent=2))
if not all(checks.values()): raise SystemExit(1)
