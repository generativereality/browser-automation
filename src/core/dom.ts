// JS snippets injected via Runtime.evaluate. All interaction is JS-dispatched
// (element.click(), native value setter + input/change events) rather than
// CDP Input.* — this works on BACKGROUND tabs, which native mouse events do
// not reliably reach in headed Chrome (devtools-protocol#89). Trade-off:
// dispatched events are not isTrusted, so a few hard anti-bot / payment flows
// may reject them; escalate those to a foregrounded native path if needed.
//
// Reads and ref-resolution PIERCE shadow DOM and descend into same-origin
// iframes, so text and clickable elements are found anywhere on the page —
// the way Playwright locators do. (Cross-origin iframes are separate CDP
// targets; address those directly with -t / -m on the iframe's URL.)
//
// Refs (e1, e2, …) are stamped onto the live DOM as `data-ba-ref` attributes.
// Each CLI invocation is a fresh process, so the ref table can't live in the
// CLI — it lives in the page. Re-snapshot after any DOM-changing action.

export interface SnapshotResult {
  url: string
  title: string
  count: number
  overlayCount?: number
  overlayText?: string
  elements: Array<{ ref: string; role: string; tag: string; type: string; name: string; state: string }>
}

// Shared walker prelude: descends light DOM, open shadow roots, and same-origin
// iframes. Prepended to every expression that needs deep DOM access.
const WALK = `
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
  return parts.join(' ').replace(/\\s+/g,' ').trim();
}
`

const INTERACTIVE = `'a,button,input,select,textarea,summary,label,[role=button],[role=link],[role=tab],[role=checkbox],[role=radio],[role=option],[role=menuitem],[role=switch],[onclick],[contenteditable=""],[contenteditable=true]'`

export const SNAPSHOT_EXPR = WALK + `(() => {
  __baEachEl((el)=>{ if(el.getAttribute && el.getAttribute('data-ba-ref')) el.removeAttribute('data-ba-ref'); });
  const ptr=(el)=>{try{return getComputedStyle(el).cursor==='pointer';}catch(e){return false;}};
  // Interactive = semantic control, OR focusable (tabindex>=0), OR the OUTERMOST
  // element in a cursor:pointer chain (catches React clickable <div>s without
  // dragging in their pointer-inheriting children or huge containers).
  const isInteractive=(el)=>{
    try{ if(el.matches(${INTERACTIVE})) return true; }catch(e){}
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
    let name=(el.getAttribute('aria-label')||el.getAttribute('placeholder')||(type.toLowerCase()==='password'?'':(el.value||''))||el.innerText||el.textContent||el.getAttribute('title')||el.getAttribute('name')||'').toString().trim().replace(/\\s+/g,' ').slice(0,80);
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
    if(r) overlayText=(r.innerText||'').replace(/\\s+/g,' ').trim().slice(0,600);
  }catch(e){}
  return {url:location.href,title:document.title,count:out.length,overlayCount:overlayEls.length,overlayText,elements:out};
})()`

// The default (untrusted) click. It needs no focus, so the tab stays in the
// background, but `el.click()` alone fires only `click`, and headless UI
// libraries act on pointer events: a Radix DropdownMenu trigger opens on
// `pointerdown` and ignored it. So the click is preceded by the pointer and
// mouse events a real one sends, at the element's centre, as a mouse would.
// Like a browser, a `pointerdown` whose default is prevented gets no
// `mousedown`/`mouseup` and moves no focus. It still ends in `el.click()`,
// which some controls need: a link that ignored `Input.dispatchMouseEvent`
// opened its dialog on `el.click()` (references/page-recipes.md).
//
// One exception: a Radix Select option ignores a `pointerup` that lands right
// after the `pointerdown` that opened the list, so it is picked the way a
// keyboard picks it, focus + Enter, which needs no focus on the tab either.
export function clickExpr(ref: string): string {
  const r = JSON.stringify(ref)
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    el.scrollIntoView({block:'center',inline:'center'});
    const tag=el.tagName.toLowerCase();
    if(el.getAttribute('role')==='option'&&el.closest('[data-radix-select-viewport]')){
      el.focus({preventScroll:true});
      const k={key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true,composed:true,view:window};
      el.dispatchEvent(new KeyboardEvent('keydown',k));
      el.dispatchEvent(new KeyboardEvent('keyup',k));
      return {ok:true,tag,via:'keyboard'};
    }
    const b=el.getBoundingClientRect();
    const x=b.left+b.width/2,y=b.top+b.height/2;
    const o={bubbles:true,cancelable:true,composed:true,view:window,clientX:x,clientY:y,screenX:x,screenY:y,button:0,buttons:1,detail:1,pointerId:1,pointerType:'mouse',isPrimary:true};
    const up={...o,buttons:0};
    el.dispatchEvent(new PointerEvent('pointerover',o));
    el.dispatchEvent(new PointerEvent('pointerenter',{...o,bubbles:false,cancelable:false}));
    el.dispatchEvent(new MouseEvent('mouseover',o));
    const down=el.dispatchEvent(new PointerEvent('pointerdown',o));
    if(down&&el.dispatchEvent(new MouseEvent('mousedown',o))&&typeof el.focus==='function')el.focus({preventScroll:true});
    el.dispatchEvent(new PointerEvent('pointerup',up));
    if(down)el.dispatchEvent(new MouseEvent('mouseup',up));
    el.click();
    return {ok:true,tag};
  })()`
}

const KEY_CODES: Record<string, number> = { Enter: 13, Escape: 27, Tab: 9, ' ': 32, Backspace: 8, Delete: 46, ArrowUp: 38, ArrowDown: 40, ArrowLeft: 37, ArrowRight: 39, Home: 36, End: 35, PageUp: 33, PageDown: 34 }

// `key`: focus a ref and dispatch keydown + keyup for one key (an
// `event.key` name such as Enter, Escape, ArrowDown, or one character),
// without bringing the tab to the front. For listboxes, menus and cmdk-style
// lists that act on the keyboard. Untrusted, like the default click: it fires
// handlers but types nothing into a text field (use `fill` for that).
export function keyExpr(ref: string, key: string): string {
  const r = JSON.stringify(ref)
  const name = key === 'Space' ? ' ' : key
  const keyCode = KEY_CODES[name] ?? (name.length === 1 ? name.toUpperCase().charCodeAt(0) : 0)
  const code = name === ' ' ? 'Space' : /^[a-z]$/i.test(name) ? `Key${name.toUpperCase()}` : /^[0-9]$/.test(name) ? `Digit${name}` : name
  const k = JSON.stringify({ key: name, code, keyCode, which: keyCode, bubbles: true, cancelable: true, composed: true })
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    el.scrollIntoView({block:'center',inline:'center'});
    if(typeof el.focus==='function')el.focus({preventScroll:true});
    const t=document.activeElement&&el.contains(document.activeElement)?document.activeElement:el;
    const k={...${k},view:window};
    t.dispatchEvent(new KeyboardEvent('keydown',k));
    t.dispatchEvent(new KeyboardEvent('keyup',k));
    return {ok:true,tag:el.tagName.toLowerCase()};
  })()`
}

// Actionability probe for `click --trusted` — one snapshot of whether the
// element is ready to receive a real mouse click *right now*. Scrolls into view,
// then returns its current click-point (viewport-center, clamped into the
// viewport) together with `hit`: does that point hit-test to the element (or a
// descendant)? i.e. is the element the topmost, unoccluded target there.
//
// WHY this exists: dispatching CDP mouse events at coordinates resolved ONCE,
// immediately, is the documented failure of the old trusted path — for menus /
// popovers / dropdowns that ANIMATE in (LinkedIn's artdeco dropdown, Radix
// content), the press lands on stale coordinates (the item is still sliding) or
// on an overlay still covering it, so the item only *highlights* (the hover from
// mouseMoved) without its click handler ever firing. The caller polls this until
// the point is BOTH hittable and stable across two samples — Playwright's
// actionability model — then dispatches at the settled point. The hit-test
// pierces the element's own shadow root and tolerates a shadow-host topmost.
export function actionabilityExpr(ref: string): string {
  const r = JSON.stringify(ref)
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    el.scrollIntoView({block:'center',inline:'center'});
    const b=el.getBoundingClientRect();
    if(b.width===0&&b.height===0)return {err:'ref '+${r}+' has zero size / not visible'};
    const vw=innerWidth,vh=innerHeight;
    const x=Math.min(Math.max(b.left+b.width/2,1),vw-1);
    const y=Math.min(Math.max(b.top+b.height/2,1),vh-1);
    const root=el.getRootNode();
    let top=(root&&root.elementFromPoint?root:document).elementFromPoint(x,y);
    // descend through any shadow root under the point to find the deepest target
    while(top&&top.shadowRoot){const inner=top.shadowRoot.elementFromPoint(x,y);if(!inner||inner===top)break;top=inner;}
    const hit=!!top&&(top===el||el.contains(top)||(top.contains&&top.contains(el)));
    return {ok:true,tag:el.tagName.toLowerCase(),x,y,hit};
  })()`
}

export function fillExpr(ref: string, value: string, submit: boolean): string {
  const r = JSON.stringify(ref)
  const v = JSON.stringify(value)
  return WALK + `(() => {
    let el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    // the snapshot lists a field's label beside it, under the same name: fill what it labels
    if(el.tagName==='LABEL'&&el.control) el=el.control;
    if(!el.isContentEditable&&!('value' in el)) return {err:'ref '+${r}+' is a <'+el.tagName.toLowerCase()+'>, not a field to fill'};
    el.scrollIntoView({block:'center',inline:'center'});
    el.focus();
    if(el.isContentEditable){
      el.textContent=${v};
      el.dispatchEvent(new InputEvent('input',{bubbles:true}));
    } else {
      const proto=[HTMLTextAreaElement,HTMLInputElement,HTMLSelectElement].find((k)=>el instanceof k);
      const setter=proto&&Object.getOwnPropertyDescriptor(proto.prototype,'value').set;
      if(setter)setter.call(el,${v});else el.value=${v};
      el.dispatchEvent(new Event('input',{bubbles:true}));
      el.dispatchEvent(new Event('change',{bubbles:true}));
    }
    if(${submit ? 'true' : 'false'}){
      const form=el.form||el.closest('form');
      if(form&&form.requestSubmit)form.requestSubmit();
      else if(form)form.submit();
      else{
        el.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',keyCode:13,bubbles:true}));
        el.dispatchEvent(new KeyboardEvent('keyup',{key:'Enter',keyCode:13,bubbles:true}));
      }
    }
    if((el.getAttribute('type')||'').toLowerCase()==='password')return {ok:true,value:'[redacted: password field]'};
    return {ok:true,value:el.value!==undefined?String(el.value).slice(0,80):${v}};
  })()`
}

/** Focus + scroll an element by ref and select-all its existing value. Used by
 *  `fill --native`: the actual character insertion is then driven via CDP
 *  Input.insertText, which fires trusted events that controlled React forms
 *  (RHF, Final Form, Formik Controller) actually subscribe to. */
export function focusAndSelectExpr(ref: string): string {
  const r = JSON.stringify(ref)
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    el.scrollIntoView({block:'center',inline:'center'});
    el.focus();
    // Select-all in JS so the subsequent Input.insertText REPLACES the field
    // rather than appending. Doing this here (not via a synthetic Cmd+A key
    // chord) keeps the trusted-fill path from ever dispatching a Meta-modified
    // key event — an unhandled one of those leaks to the macOS main menu and
    // pops system UI (e.g. "About This Mac"). Inputs/textareas: .select();
    // contenteditable: the Selection API.
    try{
      if(typeof el.select==='function') el.select();
      else if(el.isContentEditable){
        const range=document.createRange();range.selectNodeContents(el);
        const sel=window.getSelection();sel.removeAllRanges();sel.addRange(range);
      }
    }catch(e){}
    return {ok:true,tag:el.tagName.toLowerCase(),len:el.value!==undefined?String(el.value).length:0};
  })()`
}

/** Re-read an input/textarea/contenteditable's effective value AND, when present,
 *  React's internal `_valueTracker.getValue()` — which is what React's onChange
 *  fires on. A divergence between the two is the canonical signature of
 *  "DOM value set but React form-state stayed stale" (the controlled-form
 *  stickiness gotcha — see SKILL.md). Also reports whether a React fiber is
 *  attached at all, so callers can tell "controlled component" from "plain DOM". */
export function readValueAndTrackerExpr(ref: string): string {
  const r = JSON.stringify(ref)
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    const isPassword=(el.getAttribute('type')||'').toLowerCase()==='password';
    const value=isPassword?'[redacted: password field]':el.value!==undefined?String(el.value):(el.isContentEditable?(el.textContent||''):'');
    let trackerValue=null;
    try{ const t=el._valueTracker; if(t&&typeof t.getValue==='function') trackerValue=isPassword?'[redacted: password field]':String(t.getValue()); }catch(e){}
    let hasReactFiber=false;
    try{ hasReactFiber=Object.keys(el).some(k=>k.startsWith('__reactProps$')||k.startsWith('__reactFiber$')); }catch(e){}
    return {value,trackerValue,hasReactFiber};
  })()`
}

/** Return the live element for a ref as an OBJECT (evaluate with
 *  returnByValue:false) so the caller gets a Runtime RemoteObject `objectId`,
 *  which `DOM.setFileInputFiles` accepts directly. Resolves through shadow DOM
 *  and same-origin iframes like every other ref op. Yields `null` (subtype
 *  'null', no objectId) when the ref is stale. */
export function findRefExpr(ref: string): string {
  const r = JSON.stringify(ref)
  return WALK + `(() => __baFind(${r}))()`
}

/** JS-dispatched drag-and-drop of injected files onto an element by ref. Builds
 *  real File objects from base64 bytes, assembles a DataTransfer, and fires the
 *  full dragenter→dragover→drop sequence (each carrying dataTransfer.files) so
 *  drop-zone handlers that read `e.dataTransfer.files` fire. The events are
 *  synthetic (isTrusted=false) — drop zones that gate on isTrusted need the
 *  trusted CDP path (`drop` without --js) instead. `files` is [{name,type,b64}]. */
export function dropExpr(ref: string, files: Array<{ name: string; type: string; b64: string }>): string {
  const r = JSON.stringify(ref)
  const f = JSON.stringify(files)
  return WALK + `(() => {
    const el=__baFind(${r});
    if(!el)return {err:'ref not found: '+${r}+' (re-run snapshot)'};
    el.scrollIntoView({block:'center',inline:'center'});
    const dt=new DataTransfer();
    for(const spec of ${f}){
      const bin=atob(spec.b64); const u8=new Uint8Array(bin.length);
      for(let i=0;i<bin.length;i++) u8[i]=bin.charCodeAt(i);
      dt.items.add(new File([u8],spec.name,{type:spec.type}));
    }
    const b=el.getBoundingClientRect();
    const cx=b.left+b.width/2, cy=b.top+b.height/2;
    const fire=(type)=>{
      const ev=new DragEvent(type,{bubbles:true,cancelable:true,clientX:cx,clientY:cy});
      try{ Object.defineProperty(ev,'dataTransfer',{value:dt}); }catch(e){}
      el.dispatchEvent(ev);
      return ev.defaultPrevented;
    };
    fire('dragenter'); fire('dragover'); fire('drop');
    return {ok:true,tag:el.tagName.toLowerCase(),count:dt.files.length};
  })()`
}

export function readExpr(selector?: string): string {
  const root = selector ? `__baQuery(${JSON.stringify(selector)})` : `document.body`
  const notFound = selector ? `'(no element matches ' + ${JSON.stringify(selector)} + ')'` : `''`
  return WALK + `(() => { const r=${root}; return r ? __baText(r) : ${notFound}; })()`
}
