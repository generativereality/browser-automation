# Page recipes — controls that need more than `click`

Each of these looks like "the site is broken" or "the ref went stale" the first time, and
each cost a real session at least one wrong diagnosis.

## Clicks: synthetic and trusted are BOTH needed, on different controls

Never generalise from one control. On the same site, a dropdown menu ignored untrusted
clicks and needed `click --trusted`, while a link-styled **Withdraw** anchor was the
reverse: `Input.dispatchMouseEvent` at its centre silently did nothing, and `el.click()`
opened the confirm dialog every time. Try both before concluding a control is broken.

## Radix menus open on `pointerdown`: a plain `click` handles it

A Radix `DropdownMenu` trigger, a row "⋯" trigger or a Select trigger acts on
`pointerdown`, not on `click`. The default `click` sends `pointerdown` and the rest of a
real click's events before `click`, so it opens them without taking focus, and the items
take a plain `click` after a re-snapshot. A Radix Select option is picked by keyboard
(focus + Enter), because Select ignores a `pointerup` that comes right after the
`pointerdown` that opened it; `click` does this by itself and prints `(keyboard)`.

Older CLIs sent only `element.click()`, so the trigger stayed shut and the snapshot had no
`[role=menuitem]` in it. ⚠️ With those, never send `click` and then a hand-rolled pointer
sequence: two activations toggle the menu open and shut again, which looks identical to
it never opening.

## Phone-sized screenshots of a signed-out page

Use a login context with an empty profile, so nothing is signed in, and `screenshot --viewport`:

```bash
browser-automation goto -s phone --context signed-out --empty-profile http://localhost:5173/sign-up
browser-automation screenshot -s phone --viewport 384x740@3 --mobile --reload -o sign-up-phone.png
```

- `--viewport WIDTHxHEIGHT@SCALE` is in CSS pixels; the PNG is that times the scale (here 1152×2220).
  It holds for this one capture only: the tab goes back to its window's size afterwards.
- `--mobile` applies the page's phone CSS (`@media (max-width: …)`) and turns touch on.
- `--reload` loads the page again at that size first. Leave it out for a page whose layout is
  CSS alone; keep it for one that measures the window in script when it loads.

## Dialogs: filter by visibility, not by role

A page can hold several hidden `[role=dialog]` nodes (search overlays, ad-option panels).
`querySelector('[role=dialog]')` returns an empty one, and your automation reports "no
button" after an action that actually worked. Match `offsetParent !== null` (or `.open`)
**plus** the text you expect.

## Infinite scroll stalls in a background tab

Chrome throttles timers and IntersectionObservers in unfocused tabs, so a lazy-loading
list stops after a page or two however you scroll it, and it fails by **stalling
silently**, which reads as "the list is capped". Measured on a 144-row list: window
scroll, container `scrollTop`, synthetic `wheel` events and a 12000px emulated viewport
all stalled at 30 rows; bringing the tab to the front walked the same loop to 144,
matching the count in the page's own header.

So when a list "won't paginate", **make the tab render before concluding anything about
the site**: `focus -s [session]` first, and if the count still stalls, `focus --raise`,
which really fronts the tab. ⚠️ `--raise` takes the operator's screen, so keep it to a
bounded step and tell them. Then scroll until the row count stops rising, and check it
against whatever count the page displays.

⛔ **`Emulation.clearDeviceMetricsOverride` does not reliably restore the real
viewport.** If you override device metrics, set them back to the real size explicitly.
Otherwise `getBoundingClientRect` coordinates are computed in a viewport the window does
not have, and every coordinate-based click lands nowhere and reports success.

## Uploads in a background tab do nothing, with no error

A file you hand a hidden tab is not loaded: Chrome holds back media in a tab whose
`document.visibilityState` is `hidden`, and a plain `focus` does not change that. The
composer or crop dialog then waits forever and reports nothing. Measured 15 Dec 2026 on
Threads' composer (a 24.9 MB film), Meta's composers and Bluesky's avatar crop: none
applied in a background tab; after `focus --raise` the same steps saved at once. So
**before any upload or crop** (a post's video or image, a profile picture, a banner):
`focus --raise` the tab, check `document.visibilityState === "visible"`, then
`upload`/`setfiles`, and read the result back (the preview in the composer, the new
picture on the profile). Keep the raise bounded and say so: it takes the operator's
screen.

## Social profile editors: what each needs (15 Dec 2026)

- **Read the signed-in handle before any write.** One Chrome profile holds one sign-in
  per site; a brand's edit can land on another brand's account. Read the handle the page
  shows (profile menu or link) and match it to the account you mean; keep one
  `--context` per brand account where several share a place.
- **`click --trusted` to save**: X's avatar, Instagram, TikTok, Threads and the Facebook
  Page ignore a synthetic click on their Save/Apply.
- **X stacks a crop dialog per retry**: after a retried upload, press the *last* Apply.
- **YouTube Studio hangs on a blank page** in a background tab when older Studio tabs are
  open (its bundle never runs): close every Studio tab, open a new one, `network --reload`.
- **Threads signs in through Instagram's account picker** (one tap, no password).
- **Not settable on the web**: Instagram's link and TikTok's website; those are a step on
  the phone.
- **A new TikTok picture shows publicly only after a few hours**: read it back later,
  not as failed.
- Text into Threads' editor: a trusted click on the box, then CDP `Input.insertText`
  (`fill` leaves it empty).

## Schedulers' date and time boxes: what each takes (16 Dec 2026)

A scheduler's hour and minute boxes often ignore typed text and keep their old value, and
a caption box can keep the file name it was given. **Read every field back (date, hour,
minute, AM/PM, zone, caption) before pressing Schedule**; the press is not the proof.

- **Meta Business Suite, a reel's time boxes** (hours, minutes) ignore `Input.insertText`
  and `fill`. `click --trusted` the box, then send each digit as its own key:
  `browser-automation cdp -s <s> Input.dispatchKeyEvent '{"type":"keyDown","text":"1"}'`
  (then `keyUp`), one pair per digit.
- **Threads' scheduler hour box** took a wrong value from `Input.insertText`;
  `fill --native --verify` set it.
- **TikTok Studio's caption** (Draft.js) starts as the file name. Select it all first,
  `cdp Input.dispatchKeyEvent '{"type":"keyDown","commands":["selectAll"]}'`, then
  `cdp Input.insertText` replaces it.
- **YouTube Studio's time box is a list**, its options numbered in seconds since midnight
  (17:00 is 61200). Open it with `click --trusted` and pick the option: with a typed time
  and the list still open, *Schedule* only saved a draft (21 Dec 2026). Pick the day by
  clicking its `.calendar-day`.
- **TikTok Studio's Photos tab** takes a carousel (9 images went in) and schedules it the
  way it does a video.
- **Meta's composers**: each mm/dd/yyyy box opens a calendar; click the day's
  `[role=button]`. Remove old `data-ba-ref` stamps before tagging the hour, minute and
  AM/PM boxes again, or the press lands on an earlier box.
- **Threads' calendar sits outside its `[role=dialog]`**, so a search inside the dialog
  misses it. Read the line *Posting <day> at <time>* before pressing *Schedule*.

## Bing Webmaster Tools: a work account lands on the signed-out page once (21 Dec 2026)

After the password for a work (Entra) account, the tab can end on the signed-out welcome
page although the sign-in worked. Don't ask the person for the password again: click *Sign
In*, pick *Microsoft*, and it opens signed in. In *URL Inspection*, use a plain `fill` on
the box (`fill --native` timed out), and take a new `snapshot` after each page load before
using a ref.

## When a page drops back with no reason, read the call it made

Some pages say only *"not approved"* or start over, while the reason sits in the JSON
the page fetched for itself. Read that call from the signed-in tab before guessing:
`eval` a `fetch(<the call's path>, {credentials: "include"}).then(r => r.text())`, and
find the path by watching the page's own requests (`network`). **TikTok's business
verification** goes back to *Get started* after a rejection and the notice gives no
reason; `/api/ba/business/suite/verification/index/` holds it (`status` 4 = rejected,
`failReason`, `finish_time`). Read only; never post to such a call.

## Rich composers accept `fill` and still submit nothing

`contenteditable` composers wired to React show your text in the DOM while React's state
stays empty, so the **Send** button never enables, and re-reading the element confirms
your text, which makes it look like a UI bug. Use `fill --native` on such a composer from
the start. ⛔ Clearing it with `el.innerHTML = ""` makes it worse: it can collapse the
whole action row until a reload.

## Log out, then navigate, as separate calls

A logout `fetch` and a `goto` in one chain race: the logout returns `{"success":true}`
and you still land on the signed-in page, because the navigation resolves against a
session the request has not finished clearing. The tell is a login URL that renders
signed-in content. Issue the request, confirm it returned, then `goto` in a **separate**
invocation and assert `location.pathname`.

## Attach an image to a GitHub PR or issue

A committed image cannot be shown in a PR body on a **private** repo: GitHub's image
proxy fetches without the viewer's credentials, so `…/blob/[sha]/x.png?raw=true` renders
broken (`naturalWidth: 0`). Only a **user-attachment** renders, and that exists only
because a browser uploaded it.

⭐ **Stamp the ref yourself.** The comment form's file input is `display:none`, so
`snapshot` never gives it an `eN` ref, and `setfiles` needs one. Setting the attribute
by hand is enough:

```bash
browser-automation goto -s pr "https://github.com/[org]/[repo]/pull/[n]"
# 1. The comment form is lazy-rendered; wait until it exists.
browser-automation eval -s pr 'document.querySelector("input#fc-new_comment_field") ? "ready" : "waiting"'
# 2. Stamp a ref on the input, then setfiles.
browser-automation eval -s pr '(() => { document.querySelector("input#fc-new_comment_field").setAttribute("data-ba-ref", "e998"); return "ok"; })()'
browser-automation setfiles -s pr e998 /abs/one.png /abs/two.png
# 3. Poll the textarea until every upload has landed, then read the URLs out.
browser-automation eval -s pr '(() => String((document.querySelector("textarea#new_comment_field").value.match(/user-attachments\/assets\/[0-9a-f-]+/g) || []).length))()'
browser-automation eval -s pr 'document.querySelector("textarea#new_comment_field").value'
# 4. Clear the draft with the native value setter. Do NOT submit the comment.
browser-automation eval -s pr '(() => { const t = document.querySelector("textarea#new_comment_field"); Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set.call(t, ""); t.dispatchEvent(new Event("input", { bubbles: true })); return t.value === ""; })()'
# 5. Put the harvested <img> tags into the body: gh pr edit --body-file …
```

The uploaded URLs are plain text from then on, so **harvest them, don't re-upload**, and
place them anywhere, including the PR description via `gh pr edit`. If ref-stamping ever
stops working, raw per-tab CDP `DOM.setFileInputFiles` on `input[type="file"]` is what
`setfiles` does internally, and it fires the trusted `input`/`change` GitHub listens for.

Traps:

- ⛔ **`upload --click` on "Paste, drop, or click to add files" reports success and
  stages nothing.** *"delivered N file(s) to the page's file handler via chooser"* means
  delivery to *a* handler, not GitHub accepting the files; the textarea stays empty.
- `snapshot` caps at about 200 elements, so on a long PR the attach control never gets a
  ref. A hand-stamped ref must be shaped `e[number]`; anything else is rejected.
- The description editor itself is not reachable this way (its menu renders lazily).
  Use `gh pr edit` for the body and the browser only for the upload.
- **Verify the images render, not that the markup is there.** Attachments go through a
  proxy, so filter on `alt` rather than `src`, force lazy images to load
  (`img.loading = "eager"`), and assert `naturalWidth > 0`. An image below the fold
  reports 0 only because it has not loaded.
- A mid-session "Single sign-on to [org]" wall is normal on an enterprise org; its
  **Continue** resumes an already-valid IdP session. If it asks for credentials or MFA,
  stop and hand back to the operator.
