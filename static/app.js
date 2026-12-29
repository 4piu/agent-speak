// Small shared behaviours for the signed-in pages (no inline script: CSP).
// Pages work without it except for these conveniences.
"use strict";

// Times in the browser's own zone: "10:42", "Today 10:42", "12 Nov".
function localTimes(root) {
  const now = new Date();
  const sameDay = (a, b) => a.toDateString() === b.toDateString();
  const yesterday = new Date(now.getTime() - 86400000);
  // In the page's language, as its words are.
  const language = say.locale();
  const clock = (date) => date.toLocaleTimeString(language, { hour: "2-digit", minute: "2-digit" }).replace(/\s/g, "\u00a0");
  const day = (date) => date.toLocaleDateString(language, { day: "numeric", month: "short" });
  for (const element of root.querySelectorAll("time[data-format]")) {
    const date = new Date(element.getAttribute("datetime"));
    if (isNaN(date)) continue;
    const format = element.dataset.format;
    let text;
    if (format === "date") text = day(date);
    else if (format === "day") {
      // A log line: always the time too ("Yesterday" alone says little).
      text = (sameDay(date, now) ? say("today") : sameDay(date, yesterday) ? say("yesterday") : day(date))
        + "\u00a0" + clock(date);
    } else text = sameDay(date, now) ? clock(date) : day(date) + " " + clock(date);
    element.textContent = text;
    element.title = date.toLocaleString(language);
  }
}

// "Show all" only when a quote is actually clamped.
function clamps(root) {
  for (const quote of root.querySelectorAll("[data-clamp]")) {
    const button = quote.parentElement.querySelector("[data-show-all]");
    if (button) button.hidden = quote.scrollHeight <= quote.clientHeight + 1;
  }
}

function refresh(root) {
  localTimes(root);
  clamps(root);
}

document.addEventListener("DOMContentLoaded", () => {
  refresh(document);
  // A card opened from a link (#anchor) scrolls into view.
  if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView({ block: "center" });
});
document.addEventListener("htmx:afterSwap", (event) => refresh(event.target));

// One app: links and forms swap only <main>. The header's tab follows the
// address; a link starts at the top, a change (a switch, a rename) stays put.
// A workspace's pages live under /w/<id>; the tab is what follows.
function tabOf(path) {
  const rest = path.replace(/^\/w\/[^/]+/, "") || "/";
  return rest === "/" || rest.startsWith("/history") || rest.startsWith("/activity") ? "" : rest.split("/")[1];
}
function markTab(path = location.pathname) {
  const tab = tabOf(path);
  for (const link of document.querySelectorAll(".app-nav a")) {
    if (tabOf(link.getAttribute("href")) === tab) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
}
// Moving between tabs, the page slides the way the tabs lie: from the
// right for a tab further along. Set before the swap's view transition,
// cleared once it has run.
function slideToward(link) {
  const links = [...document.querySelectorAll(".app-nav a")];
  const from = links.findIndex((each) => each.getAttribute("aria-current") === "page");
  const to = links.indexOf(link);
  if (from < 0 || to < 0 || from === to) return;
  document.documentElement.dataset.slide = to > from ? "next" : "back";
  setTimeout(() => delete document.documentElement.dataset.slide, 600);
}
document.addEventListener("click", (event) => {
  const link = event.target.closest?.(".app-nav a");
  if (link) slideToward(link);
}, true);

// Phones: a sideways swipe anywhere below the header moves to the next or
// previous tab, and the page follows the finger: let go past a third of
// the screen (or flick) and the next tab slides in; short of it, the page
// springs back. Not from the screen's edges (the browser's own back and
// forward), in a field, a slider, a drag handle or anything that scrolls
// sideways, or while a pop-up is open.
(function swipeTabs() {
  const phone = matchMedia("(max-width: 899px)");
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  let track = null;
  function holds(element) {
    for (let node = element; node && node !== document.body; node = node.parentElement) {
      if (node.matches("input, textarea, select, wa-slider, wa-switch, [data-grip], pre")) return true;
      if (node.scrollWidth > node.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(node).overflowX)) return true;
    }
    return false;
  }
  // The tab a swipe of `dx` goes to: toward the start is the next one
  // (right to left; left to right on right-to-left pages).
  function tabFor(dx) {
    const links = [...document.querySelectorAll(".app-nav a")];
    const at = links.findIndex((each) => each.getAttribute("aria-current") === "page");
    const forward = document.documentElement.dir === "rtl" ? dx > 0 : dx < 0;
    return at < 0 ? null : links[at + (forward ? 1 : -1)] || null;
  }
  function settle(page) {
    page.style.transition = calm.matches ? "" : `transform .25s ${EASE}, opacity .25s`;
    page.style.transform = "";
    page.style.opacity = "";
    setTimeout(() => { page.style.transition = ""; }, 260);
  }
  document.addEventListener("touchstart", (event) => {
    track = null;
    if (!phone.matches || event.touches.length !== 1) return;
    const touch = event.touches[0];
    const target = event.target;
    const page = document.querySelector("#app-main > main");
    if (!page || page.classList.contains("listen-page")) return;
    if (target.closest?.(".app-header")) return;
    if (touch.clientX < 24 || touch.clientX > innerWidth - 24 || holds(target)) return;
    if (document.querySelector("dialog[open], wa-dialog[open]")) return;
    track = { x: touch.clientX, y: touch.clientY, at: Date.now(), page, dx: 0, sideways: null };
  }, { passive: true });
  document.addEventListener("touchmove", (event) => {
    if (!track) return;
    const touch = event.touches[0];
    const dx = touch.clientX - track.x, dy = touch.clientY - track.y;
    if (track.sideways === null) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < 10) return;
      track.sideways = Math.abs(dx) > 1.5 * Math.abs(dy);
      if (!track.sideways) { track = null; return; }
    }
    event.preventDefault();
    track.dx = dx;
    if (calm.matches) return;
    // Past the first or last tab the page gives only a little.
    const shift = tabFor(dx) ? dx : dx / 4;
    track.page.style.transition = "none";
    track.page.style.transform = `translateX(${shift}px)`;
    track.page.style.opacity = String(1 - Math.min(0.5, Math.abs(shift) / innerWidth));
  }, { passive: false });
  function end() {
    const swipe = track;
    track = null;
    if (!swipe || !swipe.sideways) return;
    const { dx, page } = swipe;
    const speed = Math.abs(dx) / Math.max(1, Date.now() - swipe.at);
    const next = tabFor(dx);
    if (!next || !(Math.abs(dx) > innerWidth / 3 || (Math.abs(dx) > 40 && speed > 0.5))) {
      settle(page);
      return;
    }
    if (calm.matches) { next.click(); return; }
    // Off the screen the way it was going, then the next tab slides in.
    page.style.transition = "transform .14s ease-in, opacity .14s ease-in";
    page.style.transform = `translateX(${Math.sign(dx) * innerWidth}px)`;
    page.style.opacity = "0";
    setTimeout(() => {
      next.click();
      // Still here after a while (the request failed): put it back.
      setTimeout(() => { if (page.isConnected) settle(page); }, 3000);
    }, 140);
  }
  document.addEventListener("touchend", end, { passive: true });
  document.addEventListener("touchcancel", end, { passive: true });
})();

let keepScroll = null;
document.addEventListener("htmx:beforeRequest", (event) => {
  const source = event.detail.elt;
  keepScroll = source && source.tagName === "FORM" ? scrollY : null;
});
// On the swap itself, not after it settles: the new page's first paint
// already has its tab and scroll, so nothing jumps a frame later.
document.addEventListener("htmx:afterSwap", (event) => {
  if (!event.detail.target || event.detail.target.id !== "app-main") return;
  const path = event.detail.pathInfo?.responsePath;
  markTab(path ? new URL(path, location.href).pathname : location.pathname);
  scrollTo(0, keepScroll ?? 0);
  keepScroll = null;
  showCurrentTab();
});
document.addEventListener("htmx:historyRestore", () => {
  markTab();
  refresh(document);
  // Back or forward into another workspace: its header too.
  if (workspaceOf(location.pathname) !== document.querySelector(".ws-menu [data-workspace][checked]")) {
    if (window.htmx) htmx.ajax("GET", location.pathname + location.search, { target: "#app-header", select: "#app-header", swap: "outerHTML" });
  }
});

// Another workspace, or its settings: the page and the header change
// together, and the shell (with the player) stays, so listening goes on.
function goWithHeader(target) {
  if (!window.htmx) { location.assign(target); return; }
  htmx.ajax("GET", target, { target: "#app-main", select: "#app-main", swap: "outerHTML", selectOOB: "app-header", push: "true" });
}
// The workspace menu entry an address belongs to: the longest prefix, else
// the default workspace ("/").
function workspaceOf(path) {
  let found = null;
  for (const item of document.querySelectorAll(".ws-menu [data-workspace]")) {
    const base = item.value === "/" ? "" : item.value;
    if (base && path !== base && !path.startsWith(base + "/")) continue;
    if (!found || base.length > (found.value === "/" ? 0 : found.value.length)) found = item;
  }
  return found;
}

document.addEventListener("click", (event) => {
  const target = event.target;

  // Rename in place: the pencil turns the name into a field.
  const pencil = target.closest("[data-edit-name]");
  if (pencil) {
    event.preventDefault();
    startRename(pencil.closest(".inline-edit"));
    return;
  }
  // Clicking into the field mustn't fold the card it sits in.
  if (target.closest(".inline-rename")) {
    event.preventDefault();
    return;
  }

  // Fold and unfold: [data-expand] names the panel it shows or hides. A
  // device card closes the others.
  const toggle = target.closest("[data-expand]");
  if (toggle) {
    // A button in a fold's title (Rename) mustn't also fold it.
    if (toggle.closest("summary")) {
      event.preventDefault();
      toggle.closest("details").open = true;
    }
    const panel = document.getElementById(toggle.dataset.expand);
    if (panel) {
      const opening = panel.hidden;
      if (opening && toggle.classList.contains("device-toggle")) {
        for (const other of document.querySelectorAll(".device-toggle[aria-expanded='true']")) {
          if (other === toggle) continue;
          other.setAttribute("aria-expanded", "false");
          const otherPanel = document.getElementById(other.dataset.expand);
          if (otherPanel) otherPanel.hidden = true;
        }
      }
      if (opening) {
        panel.hidden = false;
        // Scrolled to before the slide shifts it, so it lands fully in view.
        if (!toggle.classList.contains("device-toggle")) panel.scrollIntoView({ block: "nearest" });
        showSmoothly(panel);
      } else {
        hideSmoothly(panel, () => { panel.hidden = true; });
      }
      for (const control of document.querySelectorAll(`[aria-controls="${panel.id}"]`)) {
        control.setAttribute("aria-expanded", String(opening));
      }
      // Focus a field only for an explicit edit (Rename), not for a card.
      if (opening && !toggle.classList.contains("device-toggle")) {
        panel.querySelector("input:not([type=hidden])")?.focus({ preventScroll: true });
      }
    }
    return;
  }

  // "Only some": show the picker; nothing is saved until a pick.
  const reveal = target.closest("[data-reveal]");
  if (reveal) {
    const panel = document.getElementById(reveal.dataset.reveal);
    if (panel) panel.hidden = false;
    for (const radio of reveal.parentElement.querySelectorAll("[role=radio]")) {
      radio.setAttribute("aria-checked", String(radio.closest("[data-reveal]") === reveal || radio === reveal));
    }
    return;
  }

  // Agents: the tool choice switches the command shown, within its set.
  const tool = target.closest("[data-tool]");
  if (tool) {
    const set = tool.closest("[data-commands]") || document;
    for (const pill of set.querySelectorAll("[data-tool]")) {
      pill.setAttribute("aria-pressed", String(pill === tool));
    }
    for (const command of set.querySelectorAll("[data-command]")) {
      command.hidden = command.dataset.command !== tool.dataset.tool;
    }
    resetCopy(set);
    return;
  }

  // Copy the command shown.
  const copy = target.closest("[data-copy-command]");
  if (copy) {
    const set = copy.closest("[data-commands]") || document;
    const shown = set.querySelector("[data-command]:not([hidden])");
    if (!shown) return;
    const copied = () => {
      copy.querySelector("[data-copy-icon]").hidden = true;
      copy.querySelector("[data-copied-icon]").hidden = false;
      copy.setAttribute("aria-label", say("copied"));
      set.querySelector("[data-copy-status]").textContent = say("copied");
    };
    // The Clipboard API exists only on https and localhost; a server
    // reached over plain http on the LAN gets the older copy command.
    const fallback = () => {
      if (copyByCommand(shown.textContent)) return copied();
      const range = document.createRange();
      range.selectNodeContents(shown);
      getSelection().removeAllRanges();
      getSelection().addRange(range);
      set.querySelector("[data-copy-status]").textContent = say("press-to-copy");
    };
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(shown.textContent).then(copied, fallback);
    } else {
      fallback();
    }
    return;
  }

  const showAll = target.closest("[data-show-all]");
  if (showAll) {
    const quote = showAll.parentElement.querySelector("[data-clamp]");
    const open = quote.classList.toggle("clamped") === false;
    showAll.textContent = say(open ? "show-less" : "show-all");
    return;
  }

  // A select inside a form: the chosen option shows and the list closes.
  const option = target.closest("[data-form-select] .option");
  if (option) {
    const select = option.closest("[data-form-select]");
    select.querySelector("[data-select-label]").textContent = option.textContent.trim();
    select.removeAttribute("open");
    return;
  }

  // Menus and selects close when something else is clicked.
  for (const menu of document.querySelectorAll("details.menu[open], details.select[open]")) {
    if (!menu.contains(target)) menu.removeAttribute("open");
  }
});

function copyByCommand(text) {
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  let done = false;
  try { done = document.execCommand("copy"); } catch (_) { done = false; }
  area.remove();
  return done;
}

function resetCopy(set) {
  const copy = set.querySelector("[data-copy-command]");
  if (!copy) return;
  copy.querySelector("[data-copy-icon]").hidden = false;
  copy.querySelector("[data-copied-icon]").hidden = true;
  copy.setAttribute("aria-label", say("copy-command"));
  set.querySelector("[data-copy-status]").textContent = "";
}

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  for (const menu of document.querySelectorAll("details.menu[open], details.select[open]")) {
    menu.removeAttribute("open");
    menu.querySelector("summary")?.focus();
  }
});

// The tag field: suggestions narrow as you type; "Create tag" for a new one.
document.addEventListener("input", (event) => {
  const input = event.target.closest("[data-tag-input]");
  if (!input) return;
  const field = input.closest(".tag-field");
  const popup = field.querySelector(".popup");
  const typed = input.value.trim().toLowerCase();
  let shown = 0, exact = false;
  for (const option of field.querySelectorAll("[data-tag]")) {
    const match = !typed || option.dataset.tag.includes(typed);
    option.hidden = !match;
    if (match) shown++;
    if (option.dataset.tag === typed) exact = true;
  }
  const create = field.querySelector("[data-create]");
  create.hidden = !typed || exact;
  field.querySelector("[data-create-name]").textContent = typed;
  popup.classList.toggle("has-options", shown > 0 || !create.hidden);
});

// Pressing a suggestion keeps focus in the field (Safari doesn't focus a
// pressed button), so the list stays open and the click picks the tag.
document.addEventListener("pointerdown", (event) => {
  if (event.target.closest?.(".tag-field .option")) event.preventDefault();
});

// Devices stays live: the feed says "devices" within a second of a change,
// the page is fetched again, and only the parts marked data-live are
// replaced, so an open card or a half-typed tag survives. If the cards
// themselves changed (one added or removed, a filter count, a group switch),
// <main> is swapped, unless someone is typing; then the next change does it.
document.addEventListener("htmx:afterRequest", (event) => {
  const source = event.detail.elt;
  if (!source || !source.hasAttribute("data-devices-live") || !event.detail.successful) return;
  const main = document.getElementById("app-main");
  const next = new DOMParser().parseFromString(event.detail.xhr.responseText, "text/html").getElementById("app-main");
  if (!main || !next) return;
  const shape = (root) => [...root.querySelectorAll("[data-live-shape]")].map((element) => element.dataset.liveShape).join("|");
  let changed;
  if (shape(main) === shape(next)) {
    changed = [];
    for (const fresh of next.querySelectorAll("[data-live][id]")) {
      const old = document.getElementById(fresh.id);
      if (old && !old.isEqualNode(fresh)) {
        const adopted = document.importNode(fresh, true);
        old.replaceWith(adopted);
        changed.push(adopted);
      }
    }
  } else {
    const typing = document.activeElement && main.contains(document.activeElement)
      && document.activeElement.matches("input, textarea, select");
    if (typing) return;
    // Cards open now stay open.
    const open = [...main.querySelectorAll(".device-panel:not([hidden])")].map((panel) => panel.id);
    const adopted = document.importNode(next, true);
    for (const id of open) {
      const panel = adopted.querySelector("#" + CSS.escape(id));
      if (panel) {
        panel.hidden = false;
        adopted.querySelector(`[data-expand="${CSS.escape(id)}"]`)?.setAttribute("aria-expanded", "true");
      }
    }
    main.replaceWith(adopted);
    changed = [adopted];
  }
  for (const element of changed) {
    if (window.htmx) htmx.process(element);
    refresh(element);
  }
  if (changed.length) document.dispatchEvent(new CustomEvent("agent-speak:devices-redrawn"));
});

// Folds marked data-remember-open keep their state through live updates and
// visits in this tab. Applied on swap, before the new part is painted.
function rememberedFolds(root) {
  for (const fold of root.querySelectorAll("details[data-remember-open][id]")) {
    let open = false;
    try { open = sessionStorage.getItem("fold:" + fold.id) === "open"; } catch (_) {}
    fold.open = open;
  }
}
document.addEventListener("toggle", (event) => {
  const fold = event.target;
  if (!(fold instanceof HTMLDetailsElement) || !fold.hasAttribute("data-remember-open") || !fold.id) return;
  try { sessionStorage.setItem("fold:" + fold.id, fold.open ? "open" : "closed"); } catch (_) {}
}, true);
document.addEventListener("htmx:afterSwap", () => rememberedFolds(document));
rememberedFolds(document);

// A long select list opens at its current choice.
document.addEventListener("toggle", (event) => {
  const select = event.target;
  if (!(select instanceof HTMLDetailsElement) || !select.open || !select.classList.contains("select")) return;
  const popup = select.querySelector(".popup");
  const current = select.querySelector(".popup .option.current");
  if (popup && current) popup.scrollTop = current.offsetTop - popup.clientHeight / 2 + current.offsetHeight / 2;
}, true);

// A pop-up the server opened (Settings › Engines › Remove, Sounds ›
// Delete board); Esc or a
// backdrop click goes back to the page it came from.
function openDialogs(root) {
  root.querySelectorAll("dialog[data-open]").forEach((dialog) => {
    if (dialog.open) return;
    dialog.showModal();
    const close = dialog.querySelector('a.btn[data-close], a.btn[href^="/settings"]');
    const leave = () => { if (close) location.href = close.href; };
    dialog.addEventListener("cancel", (event) => { event.preventDefault(); leave(); });
    dialog.addEventListener("click", (event) => { if (event.target === dialog) leave(); });
  });
}
document.addEventListener("DOMContentLoaded", () => openDialogs(document));
document.addEventListener("htmx:afterSettle", (event) => openDialogs(event.target));

// Inline rename: Enter or leaving the field saves a change; Esc puts the
// name back.
function startRename(edit) {
  if (!edit) return;
  edit.classList.add("editing");
  const field = edit.querySelector(".inline-field");
  field.focus();
  field.select();
}
function endRename(field, save) {
  const edit = field.closest(".inline-edit");
  const value = field.value.trim();
  if (save && value && value !== field.dataset.saved && value !== field.dataset.refused) {
    field.form.requestSubmit();
    return;
  }
  field.value = field.dataset.saved;
  edit.classList.remove("editing");
}
document.addEventListener("keydown", (event) => {
  const field = event.target.closest?.(".inline-field");
  if (!field) return;
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    endRename(field, false);
  } else if (event.key === "Enter") {
    event.preventDefault();
    endRename(field, true);
  }
}, true);
// A space typed in the field mustn't fold the card (Firefox).
document.addEventListener("keyup", (event) => {
  if (event.key === " " && event.target.closest?.(".inline-field")) event.preventDefault();
}, true);
document.addEventListener("focusout", (event) => {
  const field = event.target.closest?.(".inline-field");
  if (field && field.closest(".inline-edit.editing")) endRename(field, true);
});

// New workspace: the ID follows the name, as the server derives it
// (store.rs slug_from / free_slug), until the ID is typed in itself.
function slugFrom(name) {
  let slug = "";
  for (const character of name.trim()) {
    if (/^[a-z0-9]$/i.test(character)) slug += character.toLowerCase();
    else if (slug && !slug.endsWith("-")) slug += "-";
  }
  slug = slug.replace(/^[0-9-]+/, "").slice(0, 32).replace(/-+$/, "");
  return slug;
}
function freeSlug(wanted, taken) {
  const valid = /^[a-z](?:[a-z0-9]|-(?!-)){0,31}$/.test(wanted) && !wanted.endsWith("-");
  if (valid && !taken.has(wanted)) return wanted;
  const base = wanted.slice(0, 28).replace(/-+$/, "");
  for (let number = 2; ; number++) {
    if (!taken.has(`${base}-${number}`)) return `${base}-${number}`;
  }
}
document.addEventListener("input", (event) => {
  const form = event.target.closest?.("[data-slug-form]");
  if (!form) return;
  const slug = form.querySelector('input[name="slug"]');
  if (event.target === slug) {
    slug.dataset.typed = slug.value ? "1" : "";
    return;
  }
  if (event.target.name !== "name" || slug.dataset.typed) return;
  const name = event.target.value;
  if (!name.trim()) { slug.value = ""; return; }
  const wanted = slugFrom(name) || "workspace";
  const taken = new Set((form.dataset.taken || "").split(" ").filter(Boolean));
  slug.value = freeSlug(wanted, taken);
});

// Sounds › Play: the item plays here, in this page, not on any device. A
// phrase is spoken first, which takes a moment. Play again, or another
// item, stops the one playing.
let preview = null;
function stopPreview() {
  if (!preview) return;
  preview.audio.pause();
  URL.revokeObjectURL(preview.audio.src);
  preview.button.classList.remove("on");
  preview = null;
}
document.addEventListener("click", async (event) => {
  const button = event.target.closest?.("[data-preview]");
  if (!button) return;
  const again = preview?.button === button;
  stopPreview();
  if (again) return;
  const status = document.getElementById(button.dataset.status);
  const say = (text) => { if (status) status.textContent = text; };
  // Play now, inside the click, so the browser allows sound; the audio
  // follows once fetched.
  const audio = new Audio();
  audio.play().catch(() => {});
  preview = { audio, button };
  button.classList.add("on");
  button.setAttribute("aria-busy", "true");
  const slow = setTimeout(() => say("Speaking…"), 400);
  try {
    const response = await fetch(button.dataset.preview);
    if (!response.ok) throw new Error(await response.text());
    const blob = await response.blob();
    if (preview?.audio !== audio) return;
    say("");
    audio.src = URL.createObjectURL(blob);
    audio.addEventListener("ended", () => { if (preview?.audio === audio) stopPreview(); });
    await audio.play();
  } catch (error) {
    if (preview?.audio === audio) stopPreview();
    say(error.message || window.say("didnt-play"));
  } finally {
    clearTimeout(slow);
    button.removeAttribute("aria-busy");
  }
});

// Sounds › Upload: each chosen file (or each sound in a chosen folder, or
// each file dropped on the board) is sent as its own request body, one
// after another. Then the page the board was edited on comes back with
// the board open at its last items, naming the files not added, grouped
// by reason.
const AUDIO_FILE = /\.(wav|mp3|flac|ogg)$/i;
async function sendSound(url, file) {
  const response = await fetch(url, {
    method: "POST",
    body: file,
    headers: { "X-File-Name": encodeURIComponent(file.name) },
  });
  return response;
}
// `files`: [{ file, shown }], shown being the path inside a folder.
async function uploadSounds(upload, files, emptyFolder) {
  const { upload: url, board, back } = upload.dataset;
  const status = upload.querySelector(".test-result") || upload.closest(".board-editor")?.querySelector(".test-result");
  const skipped = [];
  upload.setAttribute("aria-busy", "true");
  try {
    for (const [index, { file, shown }] of files.entries()) {
      if (status && files.length > 1) status.textContent = say("uploading", { index: index + 1, total: files.length });
      const response = await sendSound(url, file);
      const code = new URL(response.url || location.href, location.href).searchParams.get("error");
      if (code) skipped.push({ name: shown.replaceAll(",", " "), code });
    }
    if (emptyFolder) skipped.push({ name: emptyFolder, code: "format" });
    const next = new URLSearchParams({ open: board, page: "last" });
    if (files.length === 1 && skipped.length === 1 && !emptyFolder) {
      next.set("error", skipped[0].code);
    } else if (skipped.length) {
      // Up to 5 names for each reason, then how many more.
      const listed = [];
      for (const code of new Set(skipped.map((item) => item.code))) {
        const names = skipped.filter((item) => item.code === code).map((item) => item.name);
        const shown = names.length > 6 ? [...names.slice(0, 5), say("more-count", { count: names.length - 5 })] : names;
        listed.push(...shown.map((name) => `${name}:${code}`));
      }
      next.set("skipped", listed.join(","));
    }
    location.assign(`${back}?${next}`);
  } catch {
    location.reload();
  }
}
document.addEventListener("change", (event) => {
  const input = event.target;
  const upload = input.closest?.("[data-upload]");
  if (!upload || input.type !== "file" || !input.files?.length) return;
  const folder = input.hasAttribute("webkitdirectory");
  const chosen = [...input.files];
  input.value = "";
  const files = chosen
    .filter((file) => !folder || AUDIO_FILE.test(file.name))
    .sort((a, b) => (a.webkitRelativePath || a.name).localeCompare(b.webkitRelativePath || b.name))
    // In a folder, the path inside it tells same-named files apart.
    .map((file) => ({ file, shown: folder ? file.webkitRelativePath.split("/").slice(1).join("/") || file.name : file.name }));
  const empty = folder && !files.length ? (chosen[0].webkitRelativePath || "").split("/")[0] || say("that-folder") : null;
  uploadSounds(upload, files, empty);
});
// Dropped on a board's editor: files, or folders and what's in them.
async function droppedFiles(items) {
  const found = [];
  const read = (entry, path) => new Promise((resolve) => {
    if (entry.isFile) {
      entry.file((file) => { found.push({ file, shown: path + file.name }); resolve(); }, () => resolve());
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      const all = [];
      const more = () => reader.readEntries(async (batch) => {
        if (!batch.length) {
          for (const child of all) await read(child, path + entry.name + "/");
          resolve();
        } else {
          all.push(...batch);
          more();
        }
      }, () => resolve());
      more();
    } else {
      resolve();
    }
  });
  const entries = [...items].map((item) => item.webkitGetAsEntry?.()).filter(Boolean);
  for (const entry of entries) await read(entry, "");
  return found
    .filter(({ file }) => AUDIO_FILE.test(file.name))
    .sort((a, b) => a.shown.localeCompare(b.shown));
}
document.addEventListener("dragover", (event) => {
  const zone = event.target.closest?.("[data-drop-upload]");
  if (!zone || !event.dataTransfer?.types.includes("Files")) return;
  event.preventDefault();
  zone.classList.add("dropping");
});
document.addEventListener("dragleave", (event) => {
  const zone = event.target.closest?.("[data-drop-upload]");
  if (zone && !zone.contains(event.relatedTarget)) zone.classList.remove("dropping");
});
document.addEventListener("drop", async (event) => {
  const zone = event.target.closest?.("[data-drop-upload]");
  if (!zone || !event.dataTransfer?.items?.length) return;
  event.preventDefault();
  zone.classList.remove("dropping");
  const files = await droppedFiles(event.dataTransfer.items);
  const upload = zone.closest("wa-dialog")?.querySelector("[data-upload]") ?? zone.querySelector("[data-upload]");
  if (upload) uploadSounds(upload, files, files.length ? null : say("those-files"));
});

// Menus (wa-dropdown): an item switches workspace, opens a page or a
// pop-up, picks files, or adds something to the workspace.
document.addEventListener("wa-select", (event) => {
  const item = event.detail?.item;
  if (!item) return;
  if (item.hasAttribute("data-workspace")) {
    // The same tab in the other workspace; the header changes with it.
    const base = item.closest(".ws-menu")?.dataset.base || "";
    // A workspace's bare address is its Activity; the plain "/" is the
    // listen page, so Activity is named.
    const rest = location.pathname.slice(base.length) || "/";
    const page = rest === "/" ? "/activity" : rest;
    const target = item.value === "/" ? page : item.value + page;
    goWithHeader(target);
  } else if (item.hasAttribute("data-href")) {
    goWithHeader(item.value);
  } else if (item.dataset.dialogOpen) {
    const dialog = document.getElementById(item.dataset.dialogOpen);
    if (dialog) dialog.open = true;
  } else if (item.dataset.pick) {
    document.getElementById(item.dataset.pick)?.click();
  } else if (item.dataset.post) {
    const form = document.createElement("form");
    form.method = "post";
    form.action = item.dataset.post;
    form.hidden = true;
    for (const [name, value] of [[item.dataset.field, item.value], ["on", "1"]]) {
      const field = document.createElement("input");
      field.type = "hidden";
      field.name = name;
      field.value = value;
      form.append(field);
    }
    document.getElementById("app-main").append(form);
    if (window.htmx) htmx.process(form);
    form.requestSubmit();
  }
});

// Devices: drag a card by its grip (or move it with the arrow keys) to
// change the order agents use. The new order is saved when it's dropped.
let refocusGrip = null;
function saveOrder(list) {
  const form = list.closest("form[data-reorder]");
  if (!form) return;
  const names = [...list.children].map((card) => card.dataset.name);
  if (names.join(",") === form.dataset.saved) return;
  renumber(list);
  form.querySelector('input[name="devices"]').value = names.join(",");
  form.requestSubmit();
}
function placeOrder(root) {
  for (const form of root.querySelectorAll?.("form[data-reorder]") || []) {
    form.dataset.saved = [...form.querySelectorAll("[data-name]")].map((card) => card.dataset.name).join(",");
  }
  if (refocusGrip) {
    document.querySelector(`[data-name="${CSS.escape(refocusGrip)}"] [data-grip]`)?.focus();
    refocusGrip = null;
  }
}
document.addEventListener("DOMContentLoaded", () => placeOrder(document));
document.addEventListener("htmx:afterSettle", (event) => placeOrder(event.target));
// Moves are followed on the window, not by capturing the pointer on the
// grip: moving the card in the page ends a capture in Safari, which then
// lost the drag after one step.
// Motion: short, and none when the system asks for reduced motion.
const motion = () => !matchMedia("(prefers-reduced-motion: reduce)").matches;
const EASE = "cubic-bezier(.2, 0, 0, 1)";

// Moves `card` before `before` in `list`; the cards it passes slide to
// their new places instead of jumping.
function slideMove(list, card, before) {
  const others = [...list.children].filter((other) => other !== card);
  const was = new Map(others.map((other) => [other, other.getBoundingClientRect().top]));
  list.insertBefore(card, before);
  if (!motion()) return;
  for (const other of others) {
    const shift = was.get(other) - other.getBoundingClientRect().top;
    if (shift) other.animate([{ transform: `translateY(${shift}px)` }, { transform: "none" }], { duration: 180, easing: EASE });
  }
}

// Showing and hiding: a short fade and slide. Only opacity and transform
// change, so the browser doesn't lay out the page again on every frame
// (animating height did, and dragged in long lists).
const SHOW = [{ opacity: 0, transform: "translateY(-6px)" }, { opacity: 1, transform: "none" }];
function showSmoothly(element) {
  if (motion()) element.animate(SHOW, { duration: 160, easing: EASE });
}
function hideSmoothly(element, done) {
  if (!motion()) return done();
  const run = element.animate([...SHOW].reverse(), { duration: 110, easing: "ease-in" });
  run.onfinish = run.oncancel = done;
}

// Folding cards: the contents fade in and out.
document.addEventListener("click", (event) => {
  const summary = event.target.closest?.("summary");
  const fold = summary?.parentElement;
  if (!(fold instanceof HTMLDetailsElement) || fold.classList.contains("menu") || fold.classList.contains("select")) return;
  if (event.defaultPrevented || !motion() || summary !== fold.querySelector(":scope > summary")) return;
  const contents = [...fold.children].filter((child) => child !== summary);
  if (fold.open) {
    event.preventDefault();
    if (fold.dataset.closing) return;
    fold.dataset.closing = "1";
    let left = contents.length;
    if (!left) { fold.open = false; delete fold.dataset.closing; return; }
    for (const child of contents) hideSmoothly(child, () => { if (--left === 0) { fold.open = false; delete fold.dataset.closing; } });
  } else {
    // Opened here rather than by the default action, so the fade starts
    // before the first paint: no flash of the finished contents.
    event.preventDefault();
    fold.open = true;
    contents.forEach(showSmoothly);
  }
});

function renumber(list) {
  list.querySelectorAll(".order-number").forEach((number, index) => { number.textContent = index + 1; });
}
document.addEventListener("pointerdown", (event) => {
  const grip = event.target.closest?.("[data-grip]");
  if (!grip || event.button > 0) return;
  const card = grip.closest("li");
  const list = card?.parentElement;
  if (!list) return;
  event.preventDefault();
  const id = event.pointerId;
  card.classList.add("dragging");
  const move = (moved) => {
    if (moved.pointerId !== id) return;
    moved.preventDefault();
    const others = [...list.children].filter((other) => other !== card);
    const before = others.find((other) => {
      const box = other.getBoundingClientRect();
      return moved.clientY < box.top + box.height / 2;
    }) || null;
    if (before !== card.nextElementSibling) {
      slideMove(list, card, before);
      renumber(list);
    }
  };
  const end = (ended) => {
    if (ended.pointerId !== id) return;
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", end);
    window.removeEventListener("pointercancel", end);
    card.classList.remove("dragging");
    grip.blur();
    saveOrder(list);
  };
  window.addEventListener("pointermove", move, { passive: false });
  window.addEventListener("pointerup", end);
  window.addEventListener("pointercancel", end);
});
document.addEventListener("keydown", (event) => {
  const grip = event.target.closest?.("[data-grip]");
  if (!grip || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
  event.preventDefault();
  const card = grip.closest("li");
  const list = card.parentElement;
  if (event.key === "ArrowUp" && card.previousElementSibling) slideMove(list, card, card.previousElementSibling);
  else if (event.key === "ArrowDown" && card.nextElementSibling) slideMove(list, card, card.nextElementSibling.nextElementSibling);
  else return;
  grip.focus();
  refocusGrip = card.dataset.name;
  saveOrder(list);
});

// Web Awesome controls (static/vendor/README). A control with data-bind
// copies its state into the form's hidden field of that name and submits:
// checkboxes and switches as 1 / 0, selects as their value. Number fields
// marked data-submit-on-change submit when changed. Sliders (data-save,
// one field, or two for a range) save in the background once they rest,
// so keyboard focus stays; a workspace's default volume follows its range.
function sliderText(slider) {
  return slider.range ? `${slider.minValue}–${slider.maxValue}%` : `${slider.value}%`;
}
document.addEventListener("input", (event) => {
  const slider = event.target.closest?.("wa-slider[data-save]");
  const output = slider?.closest(".slider-row")?.querySelector(".slider-value");
  if (output) output.textContent = sliderText(slider);
});
const waSaves = new WeakMap();
function saveWaSlider(slider) {
  const form = slider.closest("form");
  clearTimeout(waSaves.get(form));
  waSaves.set(form, setTimeout(async () => {
    const body = new URLSearchParams(new FormData(form));
    const names = slider.dataset.save.split(" ");
    if (slider.range) {
      body.set(names[0], slider.minValue);
      body.set(names[1], slider.maxValue);
    } else {
      body.set(names[0], slider.value);
    }
    try {
      const response = await fetch(form.getAttribute("action"), { method: "POST", body, redirect: "manual" });
      if (response.type !== "opaqueredirect" && !response.ok) location.reload();
    } catch {
      location.reload();
    }
  }, 500));
}
document.addEventListener("change", (event) => {
  const control = event.target;
  if (control.matches?.("wa-slider[data-save]")) {
    const card = control.closest(".fold-card");
    const range = card?.querySelector("wa-slider[range][data-save]");
    const single = card?.querySelector('wa-slider[data-save="default_volume"]');
    if (range && single && (control === range || control === single)) {
      const clamped = Math.min(Math.max(single.value, range.minValue), range.maxValue);
      if (clamped !== single.value) {
        single.value = clamped;
        const output = single.closest(".slider-row")?.querySelector(".slider-value");
        if (output) output.textContent = sliderText(single);
      }
    }
    saveWaSlider(control);
    return;
  }
  if (control.matches?.("[data-bind]")) {
    const form = control.closest("form");
    const field = form?.querySelector(`input[type="hidden"][name="${control.dataset.bind}"]`);
    if (!field) return;
    // An entry that opens a page (Voice › More voices…) keeps the choice.
    const link = control.querySelector?.(`wa-option[value="${CSS.escape(control.value)}"][data-href]`);
    if (link) {
      control.value = field.value;
      location.assign(link.dataset.href);
      return;
    }
    const toggle = control.localName === "wa-checkbox" || control.localName === "wa-switch";
    field.value = toggle ? (control.checked ? "1" : "0") : control.value;
    form.requestSubmit();
    return;
  }
  if (control.matches?.("[data-submit-on-change]")) {
    const form = control.closest("form");
    if (form && (!control.checkValidity || control.checkValidity())) form.requestSubmit();
  }
});

// Phone header: when a page opens, its tab scrolls into view; the fade
// that says "more tabs" goes once the end is reached. Scrolling only
// updates the fade: bringing the tab back then would fight the user's drag.
function navFade() {
  const nav = document.querySelector(".app-nav");
  // Right to left, scrollLeft runs from 0 down to minus the overflow.
  nav?.classList.toggle("at-end", Math.abs(nav.scrollLeft) + nav.clientWidth >= nav.scrollWidth - 2);
}
let shownTab = null;
function showCurrentTab() {
  const nav = document.querySelector(".app-nav");
  const current = nav?.querySelector('[aria-current="page"]');
  // Only when the page changed: live updates settle too.
  const changed = current?.getAttribute("href") !== shownTab;
  shownTab = current?.getAttribute("href") ?? null;
  if (changed && current && nav.scrollWidth > nav.clientWidth) {
    // On screen, so it holds either way the tabs run: the tab ends up
    // 16px from the row's start.
    const row = nav.getBoundingClientRect(), tab = current.getBoundingClientRect();
    if (tab.left < row.left || tab.right > row.right) {
      nav.scrollLeft += document.documentElement.dir === "rtl"
        ? tab.right - (row.right - 16)
        : tab.left - (row.left + 16);
    }
  }
  navFade();
}
showCurrentTab();
// Caught on the way down: switching workspace swaps the header and its row.
document.addEventListener("scroll", (event) => {
  if (event.target.classList?.contains("app-nav")) navFade();
}, { capture: true, passive: true });
document.addEventListener("htmx:afterSettle", showCurrentTab);
window.addEventListener("resize", navFade);

// Info icons (.info with a title): a wa-tooltip, shown at once on mouse
// hover and on keyboard focus, and toggled by a click or tap, which is
// how phones open it. A tap elsewhere or Escape closes it. The title stays
// in the markup as the text, and the fallback without this script.
let infoCount = 0;
function upgradeInfo(icon) {
  const text = icon.getAttribute("title");
  if (!text) return;
  if (!icon.id) icon.id = `info-${++infoCount}`;
  const tip = document.createElement("wa-tooltip");
  tip.setAttribute("for", icon.id);
  tip.setAttribute("trigger", "manual");
  tip.textContent = text;
  icon.removeAttribute("title");
  icon.after(tip);
}
function upgradeInfos(root) {
  if (root.matches?.(".info[title]")) upgradeInfo(root);
  root.querySelectorAll?.(".info[title]").forEach(upgradeInfo);
}
upgradeInfos(document);
new MutationObserver((changes) => {
  for (const change of changes) change.addedNodes.forEach(upgradeInfos);
}).observe(document.body, { childList: true, subtree: true });

const tipOf = (icon) => icon?.nextElementSibling?.localName === "wa-tooltip" ? icon.nextElementSibling : null;
const pinned = new WeakSet();
function setTip(icon, open) {
  const tip = tipOf(icon);
  if (tip && tip.open !== open) tip.open = open;
}
function closePinned(except) {
  document.querySelectorAll(".info").forEach((icon) => {
    if (icon !== except && pinned.has(icon)) { pinned.delete(icon); setTip(icon, false); }
  });
}
document.addEventListener("pointerover", (event) => {
  const icon = event.target.closest?.(".info");
  if (icon && event.pointerType === "mouse") setTip(icon, true);
});
document.addEventListener("pointerout", (event) => {
  const icon = event.target.closest?.(".info");
  if (icon && event.pointerType === "mouse" && !icon.contains(event.relatedTarget) && !pinned.has(icon)) setTip(icon, false);
});
document.addEventListener("click", (event) => {
  const icon = event.target.closest?.(".info");
  if (!icon) { closePinned(null); return; }
  // Inside a label, a tap would otherwise focus the field (and on a
  // phone open its keyboard).
  event.preventDefault();
  closePinned(icon);
  if (pinned.has(icon)) { pinned.delete(icon); setTip(icon, false); }
  else { pinned.add(icon); setTip(icon, true); }
});
document.addEventListener("keydown", (event) => {
  const icon = event.target.closest?.(".info");
  if (event.key === "Escape") { closePinned(null); if (icon) setTip(icon, false); return; }
  if (icon && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); icon.click(); }
});
document.addEventListener("focusin", (event) => {
  const icon = event.target.closest?.(".info");
  if (icon?.matches(":focus-visible")) setTip(icon, true);
});
document.addEventListener("focusout", (event) => {
  const icon = event.target.closest?.(".info");
  if (icon && !pinned.has(icon)) setTip(icon, false);
});

// A pop-up's first field takes focus when it opens (`autofocus` on a
// closed pop-up would scroll the page to it on load).
document.addEventListener("wa-after-show", (event) => {
  if (event.target.tagName !== "WA-DIALOG") return;
  event.target.querySelector("[data-autofocus]")?.focus();
});
// A button that opens a pop-up over another (Delete board over its editor).
document.addEventListener("click", (event) => {
  const button = event.target.closest?.("button[data-dialog-open]");
  if (!button) return;
  const dialog = document.getElementById(button.dataset.dialogOpen);
  if (dialog) dialog.open = true;
});

// A pop-up's title renames its item: the pencil swaps the name for a
// field; Enter or leaving it saves a change, Esc puts the name back.
function titleView(edit, editing) {
  edit.querySelector(".title-text").hidden = editing;
  edit.querySelector("[data-title-start]").hidden = editing;
  edit.querySelector(".title-form").hidden = !editing;
}
document.addEventListener("click", (event) => {
  const start = event.target.closest?.("[data-title-start]");
  if (!start) return;
  const edit = start.closest("[data-title-edit]");
  titleView(edit, true);
  const field = edit.querySelector(".title-form input:not([type=hidden])");
  field.focus();
  field.select();
});
document.addEventListener("keydown", (event) => {
  const field = event.target.closest?.(".title-form input");
  if (!field || event.key !== "Escape") return;
  // Esc leaves the rename, not the pop-up.
  event.preventDefault();
  event.stopPropagation();
  field.value = field.defaultValue;
  titleView(field.closest("[data-title-edit]"), false);
}, true);
document.addEventListener("focusout", (event) => {
  const field = event.target.closest?.(".title-form input");
  if (!field) return;
  const form = field.closest("form");
  if (form.dataset.sent) return;
  if (field.value.trim() && field.value !== field.defaultValue) form.requestSubmit();
  else {
    field.value = field.defaultValue;
    titleView(field.closest("[data-title-edit]"), false);
  }
});
document.addEventListener("submit", (event) => {
  if (event.target.matches?.(".title-form")) event.target.dataset.sent = "1";
}, true);
