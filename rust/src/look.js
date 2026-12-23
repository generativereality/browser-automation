(() => {
  const noText = new Set(['hidden', 'button', 'submit', 'reset', 'image', 'search', 'range', 'color']);
  const search = (el) => /^(q|query|search|s)$/i.test(el.name || '') || el.getAttribute('role') === 'searchbox' || !!el.closest('[role=search]');
  const typedIn = (el) => {
    const tag = el.localName;
    if (tag === 'input') {
      if (el.type === 'checkbox' || el.type === 'radio') return el.checked !== el.defaultChecked;
      if (el.type === 'file') return el.files.length > 0;
      if (noText.has(el.type)) return false;
    }
    if (tag === 'input' || tag === 'textarea') {
      if (el.disabled || el.readOnly || !el.value.trim() || /captcha/i.test(el.name + el.id) || search(el)) return false;
      return el.value !== el.defaultValue || el.getClientRects().length > 0;
    }
    if (tag === 'select') {
      const o = [...el.options];
      return o.some((x) => x.defaultSelected) ? o.some((x) => x.selected !== x.defaultSelected) : el.selectedIndex > 0;
    }
    return el.hasAttribute('contenteditable') && el.isContentEditable && !!el.textContent.trim();
  };
  const walk = (root) => {
    for (const el of root.querySelectorAll('*')) {
      if (typedIn(el)) return true;
      if (el.shadowRoot && walk(el.shadowRoot)) return true;
      if (el.localName === 'iframe') { let d = null; try { d = el.contentDocument } catch {} if (d && walk(d)) return true }
    }
    return false;
  };
  return { look: true, typed: walk(document), showing: document.visibilityState === 'visible' };
})()
