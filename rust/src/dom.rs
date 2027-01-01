// JS snippets injected via Runtime.evaluate (core/dom.ts), byte-for-byte the
// same page code: refs are stamped on the live DOM as data-ba-ref.

use serde_json::json;

const WALK: &str = r#"
function __baSkip(t){return t==='SCRIPT'||t==='STYLE'||t==='NOSCRIPT'||t==='TEMPLATE';}
function __baVisible(el){try{const s=getComputedStyle(el);if(s.display==='none'||s.visibility==='hidden'||s.opacity==='0')return false;const r=el.getBoundingClientRect();return r.width>0||r.height>0;}catch(e){return true;}}
function __baEachEl(visit){
  function rec(node){
    if(node.nodeType!==1)return;
    const tag=node.tagName;
    if(__baSkip(tag))return;
    visit(node);
    if(node.shadowRoot){for(const c of node.shadowRoot.children)rec(c);}
    if(tag==='IFRAME'){try{const d=node.contentDocument;if(d&&d.body){for(const c of d.body.children)rec(c);}}catch(e){}return;}
    for(const c of node.children)rec(c);
  }
  if(document.body){for(const c of document.body.children)rec(c);}
}
function __baFind(ref){let f=null;__baEachEl((el)=>{if(!f&&el.getAttribute&&el.getAttribute('data-ba-ref')===ref)f=el;});return f;}
function __baQuery(sel){let f=null;__baEachEl((el)=>{if(!f){try{if(el.matches&&el.matches(sel))f=el;}catch(e){}}});return f;}
function __baText(root){
  let parts=[];
  function rec(node){
    if(node.nodeType===3){const t=node.textContent;if(t&&t.trim())parts.push(t.trim());return;}
    if(node.nodeType!==1)return;
    const el=node,tag=el.tagName;
    if(__baSkip(tag))return;
    try{const s=getComputedStyle(el);if(s.display==='none'||s.visibility==='hidden')return;}catch(e){}
    if(el.shadowRoot){for(const c of el.shadowRoot.childNodes)rec(c);}
    if(tag==='IFRAME'){try{const d=el.contentDocument;if(d&&d.body)rec(d.body);}catch(e){}return;}
    for(const c of el.childNodes)rec(c);
  }
  if(root)rec(root);
  return parts.join(' ').replace(/\s+/g,' ').trim();
}
"#;

const SNAPSHOT_BODY: &str = r#"(() => {
  __baEachEl((el)=>{ if(el.getAttribute && el.getAttribute('data-ba-ref')) el.removeAttribute('data-ba-ref'); });
  const ptr=(el)=>{try{return getComputedStyle(el).cursor==='pointer';}catch(e){return false;}};
  // Interactive = semantic control, OR focusable (tabindex>=0), OR the OUTERMOST
  // element in a cursor:pointer chain (catches React clickable <div>s without
  // dragging in their pointer-inheriting children or huge containers).
  const isInteractive=(el)=>{
    try{ if(el.matches('a,button,input,select,textarea,summary,label,[role=button],[role=link],[role=tab],[role=checkbox],[role=radio],[role=option],[role=menuitem],[role=switch],[onclick],[contenteditable=""],[contenteditable=true]')) return true; }catch(e){}
    const ti=el.getAttribute&&el.getAttribute('tabindex');
    if(ti!=null&&parseInt(ti,10)>=0) return true;
    if(ptr(el)){ const p=el.parentElement; if(!p||!ptr(p)) return true; }
    return false;
  };
  const truthy=(v)=>v==='true';
  const stateOf=(el)=>{
    let checked=(el.tagName==='INPUT')?!!el.checked:false;
    const inp=el.querySelector&&el.querySelector('input[type=checkbox],input[type=radio]');
    if(inp&&inp.checked) checked=true;
    if(truthy(el.getAttribute&&el.getAttribute('aria-checked'))||truthy(el.getAttribute&&el.getAttribute('aria-selected'))||truthy(el.getAttribute&&el.getAttribute('aria-pressed'))) checked=true;
    const disabled=(el.disabled===true)||truthy(el.getAttribute&&el.getAttribute('aria-disabled'));
    return [checked?'checked':'',disabled?'disabled':''].filter(Boolean).join(' ');
  };
  // Open overlays (menus, dialogs, popovers, listboxes) are almost always WHAT
  // the agent wants to act on next — but they're portal-rendered at the END of
  // the DOM, so on a busy page their items fall past the element cap and vanish
  // from the snapshot (e.g. a dropdown menu's items, a modal's buttons). Collect
  // interactive elements in two buckets and emit OVERLAY ITEMS FIRST and uncapped,
  // so an open menu/dialog is always addressable. Standard ARIA + native popover
  // selectors keep this generic (no app-specific class names).
  const OVERLAY='[role=dialog],[role=menu],[role=listbox],[role=menubar],[aria-modal=true],dialog[open]';
  const inOverlay=(el)=>{ try{ if(el.closest&&el.closest(OVERLAY)) return true; }catch(e){} try{ if(el.matches&&el.matches(':popover-open,'+OVERLAY)) return true; }catch(e){} return false; };
  const overlayEls=[], restEls=[];
  __baEachEl((el)=>{
    if(!isInteractive(el)||!__baVisible(el))return;
    (inOverlay(el)?overlayEls:restEls).push(el);
  });
  const CAP=200;
  const chosen=overlayEls.concat(restEls.slice(0,Math.max(0,CAP-overlayEls.length)));
  const out=[]; let i=1;
  for(const el of chosen){
    const ref='e'+(i++);
    el.setAttribute('data-ba-ref',ref);
    const tag=el.tagName.toLowerCase();
    const role=el.getAttribute('role')||tag;
    const type=el.getAttribute('type')||'';
    let name=(el.getAttribute('aria-label')||el.getAttribute('placeholder')||(type.toLowerCase()==='password'?'':(el.value||''))||el.innerText||el.textContent||el.getAttribute('title')||el.getAttribute('name')||'').toString().trim().replace(/\s+/g,' ').slice(0,80);
    out.push({ref,role,tag,type,name,state:stateOf(el)});
  }
  // The open overlay's full text — so a caller can read a dialog's prompt
  // (e.g. "send this invitation to <name>", an email-gate warning) WITHOUT a
  // second round-trip. That matters for light-dismiss popovers, which close on
  // the next stray interaction: getting refs + prompt text in one snapshot lets
  // the caller verify and act before the overlay can vanish. Prefer a top-layer
  // popover (always stacked on top); else the last-in-DOM ARIA overlay.
  let overlayText='';
  try{
    const pops=[...document.querySelectorAll('[popover]')].filter(e=>{try{return e.matches(':popover-open')}catch(x){return false}});
    const others=[...document.querySelectorAll(OVERLAY)].filter(e=>__baVisible(e));
    const r=pops.length?pops[pops.length-1]:(others.length?others[others.length-1]:null);
    if(r) overlayText=(r.innerText||'').replace(/\s+/g,' ').trim().slice(0,600);
  }catch(e){}
  return {url:location.href,title:document.title,count:out.length,overlayCount:overlayEls.length,overlayText,elements:out};
})()"#;

pub fn snapshot_expr() -> String {
    format!("{WALK}{SNAPSHOT_BODY}")
}

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// Fill `$R` with the JSON-quoted ref (and other `$X` holes) in a body.
fn with_ref(body: &str, r: &str) -> String {
    format!("{WALK}{}", body.replace("$R", &q(r)))
}

const NOT_FOUND: &str = "if(!el)return {err:'ref not found: '+$R+' (re-run snapshot)'};";

pub fn click_expr(r: &str) -> String {
    with_ref(
        &format!(
            r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    el.scrollIntoView({{block:'center',inline:'center'}});
    const tag=el.tagName.toLowerCase();
    if(el.getAttribute('role')==='option'&&el.closest('[data-radix-select-viewport]')){{
      el.focus({{preventScroll:true}});
      const k={{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true,composed:true,view:window}};
      el.dispatchEvent(new KeyboardEvent('keydown',k));
      el.dispatchEvent(new KeyboardEvent('keyup',k));
      return {{ok:true,tag,via:'keyboard'}};
    }}
    const b=el.getBoundingClientRect();
    const x=b.left+b.width/2,y=b.top+b.height/2;
    const o={{bubbles:true,cancelable:true,composed:true,view:window,clientX:x,clientY:y,screenX:x,screenY:y,button:0,buttons:1,detail:1,pointerId:1,pointerType:'mouse',isPrimary:true}};
    const up={{...o,buttons:0}};
    el.dispatchEvent(new PointerEvent('pointerover',o));
    el.dispatchEvent(new PointerEvent('pointerenter',{{...o,bubbles:false,cancelable:false}}));
    el.dispatchEvent(new MouseEvent('mouseover',o));
    const down=el.dispatchEvent(new PointerEvent('pointerdown',o));
    if(down&&el.dispatchEvent(new MouseEvent('mousedown',o))&&typeof el.focus==='function')el.focus({{preventScroll:true}});
    el.dispatchEvent(new PointerEvent('pointerup',up));
    if(down)el.dispatchEvent(new MouseEvent('mouseup',up));
    el.click();
    return {{ok:true,tag}};
  }})()"#
        ),
        r,
    )
}

fn key_code(name: &str) -> u32 {
    match name {
        "Enter" => 13,
        "Escape" => 27,
        "Tab" => 9,
        " " => 32,
        "Backspace" => 8,
        "Delete" => 46,
        "ArrowUp" => 38,
        "ArrowDown" => 40,
        "ArrowLeft" => 37,
        "ArrowRight" => 39,
        "Home" => 36,
        "End" => 35,
        "PageUp" => 33,
        "PageDown" => 34,
        _ => {
            let mut it = name.encode_utf16();
            match (it.next(), it.next()) {
                (Some(c), None) => String::from_utf16_lossy(&[c]).to_uppercase().encode_utf16().next().unwrap_or(c) as u32,
                _ => 0,
            }
        }
    }
}

pub fn key_expr(r: &str, key: &str) -> String {
    let name = if key == "Space" { " " } else { key };
    let kc = key_code(name);
    let single = |f: fn(&u8) -> bool| name.len() == 1 && name.as_bytes().iter().all(f);
    let code = if name == " " {
        "Space".to_string()
    } else if single(|b| b.is_ascii_alphabetic()) {
        format!("Key{}", name.to_uppercase())
    } else if single(|b| b.is_ascii_digit()) {
        format!("Digit{name}")
    } else {
        name.to_string()
    };
    let k = json!({"key": name, "code": code, "keyCode": kc, "which": kc, "bubbles": true, "cancelable": true, "composed": true});
    with_ref(
        &format!(
            r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    el.scrollIntoView({{block:'center',inline:'center'}});
    if(typeof el.focus==='function')el.focus({{preventScroll:true}});
    const t=document.activeElement&&el.contains(document.activeElement)?document.activeElement:el;
    const k={{...{k},view:window}};
    t.dispatchEvent(new KeyboardEvent('keydown',k));
    t.dispatchEvent(new KeyboardEvent('keyup',k));
    return {{ok:true,tag:el.tagName.toLowerCase()}};
  }})()"#
        ),
        r,
    )
}

pub fn actionability_expr(r: &str) -> String {
    with_ref(
        &format!(
            r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    el.scrollIntoView({{block:'center',inline:'center'}});
    const b=el.getBoundingClientRect();
    if(b.width===0&&b.height===0)return {{err:'ref '+$R+' has zero size / not visible'}};
    const vw=innerWidth,vh=innerHeight;
    const x=Math.min(Math.max(b.left+b.width/2,1),vw-1);
    const y=Math.min(Math.max(b.top+b.height/2,1),vh-1);
    const root=el.getRootNode();
    let top=(root&&root.elementFromPoint?root:document).elementFromPoint(x,y);
    // descend through any shadow root under the point to find the deepest target
    while(top&&top.shadowRoot){{const inner=top.shadowRoot.elementFromPoint(x,y);if(!inner||inner===top)break;top=inner;}}
    const hit=!!top&&(top===el||el.contains(top)||(top.contains&&top.contains(el)));
    return {{ok:true,tag:el.tagName.toLowerCase(),x,y,hit}};
  }})()"#
        ),
        r,
    )
}

pub fn fill_expr(r: &str, value: &str, submit: bool) -> String {
    let v = q(value);
    let body = format!(
        r#"(() => {{
    let el=__baFind($R);
    {NOT_FOUND}
    // the snapshot lists a field's label beside it, under the same name: fill what it labels
    if(el.tagName==='LABEL'&&el.control) el=el.control;
    if(!el.isContentEditable&&!('value' in el)) return {{err:'ref '+$R+' is a <'+el.tagName.toLowerCase()+'>, not a field to fill'}};
    el.scrollIntoView({{block:'center',inline:'center'}});
    el.focus();
    if(el.isContentEditable){{
      el.textContent=$V;
      el.dispatchEvent(new InputEvent('input',{{bubbles:true}}));
    }} else {{
      const proto=[HTMLTextAreaElement,HTMLInputElement,HTMLSelectElement].find((k)=>el instanceof k);
      const setter=proto&&Object.getOwnPropertyDescriptor(proto.prototype,'value').set;
      if(setter)setter.call(el,$V);else el.value=$V;
      el.dispatchEvent(new Event('input',{{bubbles:true}}));
      el.dispatchEvent(new Event('change',{{bubbles:true}}));
    }}
    if({submit}){{
      const form=el.form||el.closest('form');
      if(form&&form.requestSubmit)form.requestSubmit();
      else if(form)form.submit();
      else{{
        el.dispatchEvent(new KeyboardEvent('keydown',{{key:'Enter',keyCode:13,bubbles:true}}));
        el.dispatchEvent(new KeyboardEvent('keyup',{{key:'Enter',keyCode:13,bubbles:true}}));
      }}
    }}
    if((el.getAttribute('type')||'').toLowerCase()==='password')return {{ok:true,value:'[redacted: password field]'}};
    return {{ok:true,value:el.value!==undefined?String(el.value).slice(0,80):$V}};
  }})()"#
    );
    // $R first (its JSON cannot contain "$V"), then the value.
    format!("{WALK}{}", body.replace("$R", &q(r)).replace("$V", &v))
}

pub fn focus_and_select_expr(r: &str) -> String {
    with_ref(
        &format!(
            r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    el.scrollIntoView({{block:'center',inline:'center'}});
    el.focus();
    try{{
      if(typeof el.select==='function') el.select();
      else if(el.isContentEditable){{
        const range=document.createRange();range.selectNodeContents(el);
        const sel=window.getSelection();sel.removeAllRanges();sel.addRange(range);
      }}
    }}catch(e){{}}
    return {{ok:true,tag:el.tagName.toLowerCase(),len:el.value!==undefined?String(el.value).length:0}};
  }})()"#
        ),
        r,
    )
}

pub fn read_value_and_tracker_expr(r: &str) -> String {
    with_ref(
        &format!(
            r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    const isPassword=(el.getAttribute('type')||'').toLowerCase()==='password';
    const value=isPassword?'[redacted: password field]':el.value!==undefined?String(el.value):(el.isContentEditable?(el.textContent||''):'');
    let trackerValue=null;
    try{{ const t=el._valueTracker; if(t&&typeof t.getValue==='function') trackerValue=isPassword?'[redacted: password field]':String(t.getValue()); }}catch(e){{}}
    let hasReactFiber=false;
    try{{ hasReactFiber=Object.keys(el).some(k=>k.startsWith('__reactProps$')||k.startsWith('__reactFiber$')); }}catch(e){{}}
    return {{value,trackerValue,hasReactFiber}};
  }})()"#
        ),
        r,
    )
}

pub fn find_ref_expr(r: &str) -> String {
    format!("{WALK}(() => __baFind({}))()", q(r))
}

pub fn drop_expr(r: &str, files: &serde_json::Value) -> String {
    let body = format!(
        r#"(() => {{
    const el=__baFind($R);
    {NOT_FOUND}
    el.scrollIntoView({{block:'center',inline:'center'}});
    const dt=new DataTransfer();
    for(const spec of $F){{
      const bin=atob(spec.b64); const u8=new Uint8Array(bin.length);
      for(let i=0;i<bin.length;i++) u8[i]=bin.charCodeAt(i);
      dt.items.add(new File([u8],spec.name,{{type:spec.type}}));
    }}
    const b=el.getBoundingClientRect();
    const cx=b.left+b.width/2, cy=b.top+b.height/2;
    const fire=(type)=>{{
      const ev=new DragEvent(type,{{bubbles:true,cancelable:true,clientX:cx,clientY:cy}});
      try{{ Object.defineProperty(ev,'dataTransfer',{{value:dt}}); }}catch(e){{}}
      el.dispatchEvent(ev);
      return ev.defaultPrevented;
    }};
    fire('dragenter'); fire('dragover'); fire('drop');
    return {{ok:true,tag:el.tagName.toLowerCase(),count:dt.files.length}};
  }})()"#
    );
    format!("{WALK}{}", body.replace("$R", &q(r)).replace("$F", &files.to_string()))
}

pub fn read_expr(selector: Option<&str>) -> String {
    let (root, not_found) = match selector {
        Some(s) => (format!("__baQuery({})", q(s)), format!("'(no element matches ' + {} + ')'", q(s))),
        None => ("document.body".to_string(), "''".to_string()),
    };
    format!("{WALK}(() => {{ const r={root}; return r ? __baText(r) : {not_found}; }})()")
}

pub fn url_trigger_expr(url: &str) -> String {
    format!(
        "(() => {{ const a=document.createElement('a'); a.href={}; a.download=''; document.body.appendChild(a); a.click(); a.remove(); return true; }})()",
        q(url)
    )
}
