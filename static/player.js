// This browser as a speaker, inside the signed-in app. The shell around <main> stays put while htmx swaps pages, so the
// audio elements, the WebRTC connection and this script live across them.
// There is no player: the header's sound button shows whether this browser
// is listening. "Listen" makes it a device (or switches it on, or gives the
// tap it needs); "Stop" switches it off, as its switch on Devices does.
//
// The connection code follows /static/listen.js; keep the two in step.
"use strict";

(function () {
  const speech = document.getElementById("speech");
  const keepalive = document.getElementById("keepalive");
  const soundButton = document.getElementById("sound-button");
  if (!speech || !keepalive || !soundButton) return;

  // Saved in this browser only; the same keys as the listening page.
  const stored = {
    get(key, fallback) { try { return localStorage.getItem("agent-speak-" + key) ?? fallback; } catch (_) { return fallback; } },
    set(key, value) { try { localStorage.setItem("agent-speak-" + key, value); } catch (_) {} },
  };

  let me = null;          // {id, key, name, enabled} once this browser is a device
  let known = false;      // whoami has answered
  let wanted = false;     // a device, switched on: keep connected
  let pc = null;
  let disconnectTimer = null;
  let lostToOtherApp = false;
  let playRefused = false;
  let pausedSince = null;
  let pausedByUser = false;
  let context = null;
  let counted = 0;
  let bytes = 0;

  // ---- Diagnostics and state, to the server ----------------------------
  const events = [];
  let reported = null;
  function note(text) {
    events.push(new Date().toISOString().slice(11, 19) + " " + text);
    if (events.length > 50) events.shift();
  }
  // What the server is told and what the header button shows come from the
  // same rule, so Devices and the button never disagree.
  function pageState() {
    if (pausedByUser) return "paused";
    return soundNeed() ? "needs_tap" : "ready";
  }
  function report(beacon) {
    if (!wanted) return;
    const state = pageState();
    if (state === reported && !events.length) return;
    const body = JSON.stringify({ state, output: null, events: events.splice(0) });
    reported = state;
    if (beacon && navigator.sendBeacon) {
      navigator.sendBeacon("/listen/report", new Blob([body], { type: "text/plain" }));
      return;
    }
    fetch("/listen/report", { method: "POST", headers: { "Content-Type": "application/json" }, body, credentials: "same-origin", keepalive: true })
      .catch(() => { reported = null; });
  }

  // ---- Keep-alive tone (see listen.js for the numbers) -----------------
  // The keep-alive tone's level: −66 dBFS, tested on Android
  // (23 min hidden and locked, no freeze, nothing heard).
  const LEVEL_DBFS = -66;
  function keepAliveWav() {
    const rate = 8000, samples = rate * 10, hz = 15;
    const dbfs = LEVEL_DBFS;
    const amplitude = Math.sqrt(2 * Math.pow(10, dbfs / 10)) * 32767;
    const buffer = new ArrayBuffer(44 + samples * 2), view = new DataView(buffer);
    const text = (offset, value) => [...value].forEach((ch, i) => view.setUint8(offset + i, ch.charCodeAt(0)));
    text(0, "RIFF"); view.setUint32(4, 36 + samples * 2, true); text(8, "WAVEfmt ");
    view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true);
    view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true); view.setUint16(32, 2, true);
    view.setUint16(34, 16, true); text(36, "data"); view.setUint32(40, samples * 2, true);
    for (let i = 0; i < samples; i++) view.setInt16(44 + i * 2, Math.round(Math.sin(2 * Math.PI * hz * i / rate) * amplitude), true);
    return URL.createObjectURL(new Blob([buffer], { type: "audio/wav" }));
  }

  // A silent AudioContext, logged only. On iOS its "interrupted" state can't
  // tell another app taking the sound from a lock: WebKit stops Web Audio
  // whenever Safari leaves the foreground (BackgroundProcessPlaybackRestricted),
  // while <audio> elements play on. A takeover is detected from the speech
  // element instead (see the "pause" listener).
  function sentinel() {
    const AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) return;
    if (!context) {
      context = new AC();
      context.onstatechange = () => {
        note("audio context: " + context.state);
      };
      const node = context.createConstantSource ? context.createConstantSource() : context.createOscillator();
      const gain = context.createGain();
      gain.gain.value = 0;
      node.connect(gain).connect(context.destination);
      node.start();
    }
    context.resume().catch(() => {});
  }

  // null while sound can play. "tap": the browser refused to play (after a
  // reload, before any tap). "resume": paused from the system's controls,
  // taken by another app, or stopped by the system for over 5 s.
  function soundNeed() {
    if (!wanted) return null;
    if (playRefused) return "tap";
    if (pausedByUser || lostToOtherApp || (pausedSince !== null && Date.now() - pausedSince > 5000)) return "resume";
    return null;
  }

  // ---- The sound button ---------------------------------------------------
  // "Stop" while this browser is listening and can play; otherwise
  // "Listen", amber when it's switched on but needs a tap.
  function listening() {
    return wanted && soundNeed() === null;
  }
  function show() {
    const paused = wanted && !pausedByUser && speech.paused && Boolean(speech.srcObject);
    if (paused && pausedSince === null) pausedSince = Date.now();
    if (!paused) pausedSince = null;
    const on = listening();
    soundButton.hidden = !known;
    soundButton.setAttribute("aria-pressed", String(on));
    soundButton.classList.toggle("paused", wanted && !on);
    soundButton.querySelector("[data-sound-play]").hidden = on;
    soundButton.querySelector("[data-sound-stop]").hidden = !on;
    soundButton.querySelector("[data-sound-label]").textContent = on ? "Stop" : "Listen";
    if (wanted && pageState() !== reported) report(false);
  }

  function play(why) {
    if (pausedByUser || !wanted) return;
    for (const [element, name] of [[speech, "speech"], [keepalive, "keep-alive"]]) {
      if (!element.paused) continue;
      if (!(element.srcObject || element.getAttribute("src"))) continue;
      element.play().then(() => { playRefused = false; show(); }).catch((error) => {
        note(`${name}: play() failed after ${why}: ${error.name}`);
        if (error.name === "NotAllowedError") playRefused = true;
        show();
      });
    }
  }

  // Called inside a click: the browser lets this page play from now on.
  function unlock(why) {
    note(why);
    pausedByUser = false;
    lostToOtherApp = false;
    playRefused = false;
    pausedSince = null;
    sentinel();
    if (!keepalive.getAttribute("src")) keepalive.src = keepAliveWav();
    if (!speech.srcObject) speech.srcObject = new MediaStream();
    for (const element of [speech, keepalive]) {
      element.play().catch(() => {});
    }
    mediaSession();
  }

  // ---- WebRTC ------------------------------------------------------------
  async function connect() {
    clearTimeout(disconnectTimer);
    if (pc) pc.close();
    const peer = new RTCPeerConnection();
    pc = peer;
    peer.addTransceiver("audio", { direction: "recvonly" });
    peer.ontrack = (event) => {
      speech.srcObject = event.streams[0] || new MediaStream([event.track]);
      play("track");
    };
    peer.onconnectionstatechange = () => {
      if (peer !== pc) return;
      note("connection: " + peer.connectionState);
      clearTimeout(disconnectTimer);
      // A new connection starts as Ready on the server; say how this page
      // really is (it may already need a tap).
      if (peer.connectionState === "connected") { reported = null; report(false); }
      if (peer.connectionState === "failed") reconnect();
      if (peer.connectionState === "disconnected") disconnectTimer = setTimeout(reconnect, 8000);
      show();
    };
    try {
      const offer = await peer.createOffer();
      await peer.setLocalDescription(offer);
      const response = await fetch("/listen/offer", {
        method: "POST",
        headers: { "Content-Type": "application/sdp" },
        body: offer.sdp,
        credentials: "same-origin",
      });
      if (response.status === 401) { stop(); me = null; decorate(); return; }
      if (!response.ok) throw new Error(response.status + " " + (await response.text()).trim());
      if (peer !== pc) return;
      await peer.setRemoteDescription({ type: "answer", sdp: await response.text() });
    } catch (error) {
      note("connect failed: " + error.message);
      if (peer === pc) setTimeout(reconnect, 3000);
    }
    show();
  }

  function reconnect() {
    if (wanted) connect();
  }

  function start() {
    if (wanted) return;
    wanted = true;
    reported = null;
    if (!keepalive.getAttribute("src")) keepalive.src = keepAliveWav();
    if (!speech.srcObject) speech.srcObject = new MediaStream();
    connect();
    play("start");
    show();
  }

  function stop() {
    if (!wanted) return;
    note("switched off");
    wanted = false;
    clearTimeout(disconnectTimer);
    if (pc) { pc.close(); pc = null; }
    speech.pause();
    speech.srcObject = null;
    keepalive.pause();
    keepalive.removeAttribute("src");
    if ("mediaSession" in navigator) navigator.mediaSession.playbackState = "none";
    show();
  }

  function mediaSession() {
    if (!("mediaSession" in navigator)) return;
    navigator.mediaSession.metadata = new MediaMetadata({ title: "Agent Speak", artist: me ? me.name : "" });
    try {
      navigator.mediaSession.setActionHandler("play", () => {
        note("system controls: play");
        pausedByUser = false;
        navigator.mediaSession.playbackState = "playing";
        play("system play");
        show();
      });
      navigator.mediaSession.setActionHandler("pause", () => {
        note("system controls: pause");
        pausedByUser = true;
        navigator.mediaSession.playbackState = "paused";
        speech.pause();
        keepalive.pause();
        show();
      });
    } catch (_) {}
    navigator.mediaSession.playbackState = "playing";
  }

  soundButton.addEventListener("click", async () => {
    if (listening()) {
      stop();
      try {
        const body = new URLSearchParams({ action: "off" });
        const response = await fetch("/browsers/" + me.key, { method: "POST", body, credentials: "same-origin" });
        if (!response.ok) note("switching off failed: " + response.status);
      } catch (error) {
        note("switching off failed: " + error.message);
      }
      await whoami();
      refreshMain();
    } else if (wanted) {
      unlock("sound button");
      play("sound button");
      show();
    } else {
      await switchOn();
    }
  });

  // The system pausing the speech element means another app took the sound
  // (on iOS); a lock never pauses it, and
  // Android pauses only the keep-alive. iOS may then report it playing again
  // while it stays silent, so it needs a tap until one comes.
  for (const element of [speech, keepalive]) {
    element.addEventListener("pause", () => {
      if (wanted && !pausedByUser) note((element === speech ? "speech" : "keep-alive") + " paused by the system");
      if (wanted && !pausedByUser && element === speech) lostToOtherApp = true;
      show();
      setTimeout(() => play("paused"), 1000);
    });
    element.addEventListener("playing", show);
  }
  document.addEventListener("resume", () => play("page resumed"));
  document.addEventListener("freeze", () => report(true));
  addEventListener("focus", () => play("focus"));
  addEventListener("pagehide", () => report(true));
  document.addEventListener("visibilitychange", () => { if (!document.hidden) play("visible"); });
  setInterval(() => { if (events.length) report(false); }, 30000);

  // ---- Data used today, kept in this browser -----------------------------
  function countData(total) {
    const day = new Date().toDateString();
    let today = { day, bytes: 0 };
    try { const saved = JSON.parse(stored.get("data", "null")); if (saved && saved.day === day) today = saved; } catch (_) {}
    if (total > counted) today.bytes += total - counted;
    counted = total;
    stored.set("data", JSON.stringify(today));
    return today.bytes;
  }
  function dataText() {
    let bytesToday = 0;
    try { const saved = JSON.parse(stored.get("data", "null")); if (saved && saved.day === new Date().toDateString()) bytesToday = saved.bytes; } catch (_) {}
    const kb = bytesToday / 1000;
    return kb >= 1000 ? (kb / 1000).toFixed(1) + " MB" : Math.round(kb) + " KB";
  }
  setInterval(async () => {
    if (pc && !document.hidden) {
      try {
        (await pc.getStats()).forEach((stat) => {
          if (stat.type === "transport") bytes = (stat.bytesReceived || 0) + (stat.bytesSent || 0);
        });
      } catch (_) {}
      countData(bytes);
      for (const cell of document.querySelectorAll("[data-data-today]")) cell.textContent = dataText();
    }
    show();
  }, 1000);

  // ---- This browser on the pages ------------------------------------------
  function decorate() {
    const id = me ? me.id : null;
    for (const element of document.querySelectorAll("[data-device-id]")) {
      const mine = element.dataset.deviceId === id;
      for (const note of element.querySelectorAll(".this-browser-note, .this-browser-settings")) note.hidden = !mine;
    }
    const placeholder = document.getElementById("this-browser-new");
    if (placeholder) placeholder.hidden = Boolean(me);
    // This browser's row first among Browsers.
    const mine = id && document.querySelector(`.device-card[data-device-id="${CSS.escape(id)}"]`);
    if (mine) {
      const list = mine.parentElement;
      const first = placeholder && placeholder.parentElement === list ? placeholder.nextElementSibling : list.firstElementChild;
      if (first !== mine) list.insertBefore(mine, first);
    }
    for (const button of document.querySelectorAll("button[data-this-browser-on]")) {
      if (!button.closest("#this-browser-new")) button.hidden = Boolean(me && me.enabled);
    }
    for (const cell of document.querySelectorAll("[data-data-today]")) cell.textContent = dataText();
  }

  async function whoami() {
    try {
      const response = await fetch("/listen/whoami", { credentials: "same-origin", cache: "no-store" });
      me = response.status === 200 ? await response.json() : null;
    } catch (_) {
      return;
    }
    known = true;
    decorate();
    hint(me && me.enabled ? me.id : "");
    if (me && me.enabled) start();
    else stop();
    show();
  }

  // Tell the pages which device this browser is, so Activity can put its
  // items first from the first paint. A display hint, not a credential: the
  // device's own cookie stays on /listen.
  function hint(id) {
    const current = (document.cookie.match(/(?:^|;\s*)ask_here=([^;]*)/) || [])[1] || "";
    if (decodeURIComponent(current) === id) return;
    const secure = location.protocol === "https:" ? "; Secure" : "";
    document.cookie = id
      ? `ask_here=${encodeURIComponent(id)}; Path=/; SameSite=Strict; Max-Age=31536000${secure}`
      : `ask_here=; Path=/; SameSite=Strict; Max-Age=0${secure}`;
    const activity = document.getElementById("activity");
    if (activity && window.htmx) htmx.ajax("GET", "/fragments/activity", { target: activity, swap: "innerHTML", select: "unset" });
  }

  function refreshMain() {
    if (window.htmx) {
      htmx.ajax("GET", location.pathname + location.search, { target: "#app-main", select: "#app-main", swap: "outerHTML" });
    }
  }

  // "Listen" (the header, "Listen in this browser", the "This browser"
  // row's switch): the tap unlocks sound, then this browser becomes a
  // device (or is switched on).
  document.addEventListener("click", (event) => {
    const button = event.target.closest("[data-this-browser-on]");
    if (!button) return;
    event.preventDefault();
    switchOn(button.dataset.join);
  });
  // `join`: a workspace's device action; the browser is added to it too.
  async function switchOn(join) {
    unlock("switched on here");
    try {
      let response;
      if (me && !me.enabled) {
        const body = new URLSearchParams({ action: "on" });
        response = await fetch("/browsers/" + me.key, { method: "POST", body, credentials: "same-origin" });
      } else {
        response = await fetch("/listen/this-browser", { method: "POST", credentials: "same-origin" });
      }
      if (!response.ok) note("switching on failed: " + response.status);
    } catch (error) {
      note("switching on failed: " + error.message);
    }
    await whoami();
    if (join && me) {
      try {
        const body = new URLSearchParams({ item: me.id, on: "1" });
        await fetch(join, { method: "POST", body, credentials: "same-origin", redirect: "manual" });
      } catch (error) {
        note("joining the workspace failed: " + error.message);
      }
    }
    refreshMain();
  }

  // This browser's own switch on Devices: the tap that switches it on also
  // unlocks sound; switching it off stops at once.
  document.addEventListener("submit", (event) => {
    const form = event.target;
    const card = form.closest("[data-device-id]");
    if (!card || !me || card.dataset.deviceId !== me.id) return;
    const action = form.querySelector("input[name=action]");
    if (!action) return;
    if (action.value === "on") unlock("switched on here");
    if (action.value === "off" || action.value === "remove") stop();
  }, true);

  // Mark this browser before the swapped part is painted (afterSettle comes
  // a frame later, so the mark blinked on every live update).
  document.addEventListener("htmx:afterSwap", (event) => {
    if (!(event.detail && event.detail.target && event.detail.target.id === "app-main")) decorate();
  });
  document.addEventListener("htmx:afterSettle", (event) => {
    if (event.detail && event.detail.target && event.detail.target.id === "app-main") whoami();
  });
  // app.js redrew parts of Devices: mark this browser's card again.
  document.addEventListener("agent-speak:devices-redrawn", decorate);
  whoami();
})();
