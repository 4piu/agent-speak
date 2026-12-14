// Small shared behaviours for the signed-in pages (no inline script: CSP).
// Pages work without it except for these conveniences.
"use strict";

// Times in the browser's own zone: "10:42", "Today 10:42", "12 Nov".
function localTimes(root) {
  const now = new Date();
  const sameDay = (a, b) => a.toDateString() === b.toDateString();
  const yesterday = new Date(now.getTime() - 86400000);
  const clock = (date) => date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }).replace(/\s/g, "\u00a0");
  const day = (date) => date.toLocaleDateString([], { day: "numeric", month: "short" });
  for (const element of root.querySelectorAll("time[data-format]")) {
    const date = new Date(element.getAttribute("datetime"));
    if (isNaN(date)) continue;
    const format = element.dataset.format;
    let text;
    if (format === "date") text = day(date);
    else if (format === "day") {
      // A log line: always the time too ("Yesterday" alone says little).
      text = (sameDay(date, now) ? "Today" : sameDay(date, yesterday) ? "Yesterday" : day(date))
        + "\u00a0" + clock(date);
    } else text = sameDay(date, now) ? clock(date) : day(date) + " " + clock(date);
    element.textContent = text;
    element.title = date.toLocaleString();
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
function markTab() {
  const path = location.pathname;
  const tab = path === "/" || path.startsWith("/history") ? "/" : "/" + path.split("/")[1];
  for (const link of document.querySelectorAll(".app-nav a")) {
    if (link.getAttribute("href") === tab) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
}
let keepScroll = null;
document.addEventListener("htmx:beforeRequest", (event) => {
  const source = event.detail.elt;
  keepScroll = source && source.tagName === "FORM" ? scrollY : null;
});
document.addEventListener("htmx:afterSettle", (event) => {
  if (!event.detail.target || event.detail.target.id !== "app-main") return;
  markTab();
  scrollTo(0, keepScroll ?? 0);
  keepScroll = null;
});
document.addEventListener("htmx:historyRestore", () => { markTab(); refresh(document); });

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
      panel.hidden = !opening;
      for (const control of document.querySelectorAll(`[aria-controls="${panel.id}"]`)) {
        control.setAttribute("aria-expanded", String(opening));
      }
      // Focus a field only for an explicit edit (Rename), not for a card.
      if (opening && !toggle.classList.contains("device-toggle")) {
        panel.querySelector("input:not([type=hidden])")?.focus();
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
      copy.setAttribute("aria-label", "Copied");
      set.querySelector("[data-copy-status]").textContent = "Copied";
    };
    // The Clipboard API exists only on https and localhost; a server
    // reached over plain http on the LAN gets the older copy command.
    const fallback = () => {
      if (copyByCommand(shown.textContent)) return copied();
      const range = document.createRange();
      range.selectNodeContents(shown);
      getSelection().removeAllRanges();
      getSelection().addRange(range);
      set.querySelector("[data-copy-status]").textContent = "Press Ctrl+C to copy";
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
    showAll.textContent = open ? "Show less" : "Show all";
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
  copy.setAttribute("aria-label", "Copy command");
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
  const heading = popup.querySelector(".heading");
  if (heading) heading.hidden = shown === 0;
  popup.classList.toggle("has-options", shown > 0 || !create.hidden);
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
    say(error.message || "That didn't play.");
  } finally {
    clearTimeout(slow);
    button.removeAttribute("aria-busy");
  }
});

// Sounds › Upload: each chosen file (or each sound in a chosen folder)
// is sent as its own request body, one after another. One file: the
// server answers with the page to show, carrying any refusal. Several:
// the page then names the files not added, grouped by reason.
const AUDIO_FILE = /\.(wav|mp3|flac|ogg)$/i;
async function sendSound(url, file) {
  const response = await fetch(url, {
    method: "POST",
    body: file,
    headers: { "X-File-Name": encodeURIComponent(file.name) },
  });
  return response;
}
document.addEventListener("change", async (event) => {
  const input = event.target;
  const upload = input.closest?.("[data-upload]");
  if (!upload || !input.files?.length) return;
  const url = upload.dataset.upload;
  const folder = input.hasAttribute("webkitdirectory");
  const chosen = [...input.files];
  input.value = "";
  upload.setAttribute("aria-busy", "true");
  try {
    if (!folder && chosen.length === 1) {
      const response = await sendSound(url, chosen[0]);
      location.assign(response.url || location.href);
      return;
    }
    const files = chosen
      .filter((file) => !folder || AUDIO_FILE.test(file.name))
      .sort((a, b) => (a.webkitRelativePath || a.name).localeCompare(b.webkitRelativePath || b.name));
    const status = upload.closest(".sound-actions")?.querySelector(".test-result");
    const skipped = [];
    let page = location.href;
    for (const [index, file] of files.entries()) {
      if (status) status.textContent = `Uploading ${index + 1} of ${files.length}…`;
      const response = await sendSound(url, file);
      page = response.url || page;
      const code = new URL(page, location.href).searchParams.get("error");
      // In a folder, the path inside it tells same-named files apart.
      const shown = folder ? file.webkitRelativePath.split("/").slice(1).join("/") || file.name : file.name;
      if (code) skipped.push({ name: shown.replaceAll(",", " "), code });
    }
    const board = url.split("/")[2];
    const next = new URLSearchParams({ open: board, page: "last" });
    if (folder && !files.length) {
      const name = (chosen[0].webkitRelativePath || "").split("/")[0] || "That folder";
      skipped.push({ name, code: "format" });
    }
    if (skipped.length) {
      // Up to 5 names for each reason, then how many more.
      const shown = [];
      for (const code of new Set(skipped.map((item) => item.code))) {
        const names = skipped.filter((item) => item.code === code).map((item) => item.name);
        const listed = names.length > 6 ? [...names.slice(0, 5), `${names.length - 5} more`] : names;
        shown.push(...listed.map((name) => `${name}:${code}`));
      }
      next.set("skipped", shown.join(","));
    }
    location.assign(`/sounds?${next}#board-${board}`);
  } catch {
    location.reload();
  }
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
  nav?.classList.toggle("at-end", nav.scrollLeft + nav.clientWidth >= nav.scrollWidth - 2);
}
let shownTab = null;
function showCurrentTab() {
  const nav = document.querySelector(".app-nav");
  const current = nav?.querySelector('[aria-current="page"]');
  // Only when the page changed: live updates settle too.
  const changed = current?.getAttribute("href") !== shownTab;
  shownTab = current?.getAttribute("href") ?? null;
  if (changed && current && nav.scrollWidth > nav.clientWidth) {
    const left = current.offsetLeft - nav.offsetLeft;
    if (left + current.offsetWidth > nav.scrollLeft + nav.clientWidth || left < nav.scrollLeft) {
      nav.scrollLeft = left - 16;
    }
  }
  navFade();
}
showCurrentTab();
document.querySelector(".app-nav")?.addEventListener("scroll", navFade, { passive: true });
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
