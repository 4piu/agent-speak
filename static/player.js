// This browser as a speaker: the app's and the listening page's one
// player. In the app, the shell around <main> stays put while htmx swaps
// pages (the listening view among them), so the audio elements, the WebRTC
// connection and this script live across them. The header's headphones
// button (a green dot) and the listening view show whether this browser is
// listening: playing, or not. "Listen" makes it a device (or switches it
// on, or gives the tap it needs); "Stop listening" switches it off, as its
// switch on Devices does.
"use strict";

(function () {
  const speech = document.getElementById("speech");
  const keepalive = document.getElementById("keepalive");
  if (!speech || !keepalive) return;

  // Saved in this browser only; the same keys as the listening page.
  const stored = {
    get(key, fallback) { try { return localStorage.getItem("agent-speak-" + key) ?? fallback; } catch (_) { return fallback; } },
    set(key, value) { try { localStorage.setItem("agent-speak-" + key, value); } catch (_) {} },
  };

  let me = null;          // {id, key, name, enabled} once this browser is a device
  let known = false;      // whoami has answered
  let wanted = false;     // a device, switched on: keep connected
  let pc = null;
  let session = null;     // the server's number for pc's session
  let disconnectTimer = null;
  let lostToOtherApp = false;
  let playRefused = false;
  let pausedSince = null;
  let pausedByUser = false;
  let context = null;
  let counted = 0;
  let bytes = 0;

  // ---- Diagnostics and state, to the server ----------------------------
  // The server gets them in batches; the listening view's Connection log
  // shows the last 200.
  const events = [];
  const log = [];
  let reported = null;
  function note(text) {
    const line = new Date().toISOString().slice(11, 19) + " " + text;
    events.push(line);
    if (events.length > 50) events.shift();
    log.push(line);
    if (log.length > 200) log.shift();
    showLog();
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

  // ---- Listening, or not ----------------------------------------------------
  // Playing here: switched on and able to play. Off and "needs a tap" are
  // the same to the header: not listening, and the listening view says why.
  function listening() {
    return wanted && soundNeed() === null;
  }
  function show() {
    const paused = wanted && !pausedByUser && speech.paused && Boolean(speech.srcObject);
    if (paused && pausedSince === null) pausedSince = Date.now();
    if (!paused) pausedSince = null;
    const on = listening();
    // The header's way to the listening view: looked up each time, as
    // switching workspace swaps the header; absent on the listening page of
    // a device that isn't signed in.
    const listenLink = document.getElementById("listen-link");
    if (listenLink) {
      const label = say(on ? "listen-page-on" : "listen-page");
      listenLink.classList.toggle("on", on);
      listenLink.setAttribute("aria-label", label);
      listenLink.title = label;
    }
    showView();
    showCards();
    follow();
    if (wanted && pageState() !== reported) report(false);
  }

  // ---- The listening view ---------------------------------------------------
  // Drawn from the player's state each time, so it is right when htmx
  // swaps it in again.
  const byId = (id) => document.getElementById(id);
  let playedHere = false; // sound has played since this page loaded
  function showView() {
    // Until the server has said which device this is, no step is drawn.
    if (!byId("listen") || !known) return;
    const need = soundNeed();
    // Until the first tap the browser may refuse to play: offer Start.
    const first = wanted && need === "tap" && !playedHere;
    const stuck = wanted && need !== null && !first;
    const step = !wanted || first ? "start" : stuck ? "paused" : "listening";
    const root = byId("listen");
    const was = root.dataset.step;
    if (was !== step) {
      // Measured before the change: the round button the card grows from.
      const circle = was === "start" ? byId("start") : was === "paused" ? byId("resume") : null;
      const from = circle ? circle.getBoundingClientRect() : null;
      byId("start-step").hidden = step !== "start";
      byId("listening-step").hidden = step !== "listening";
      byId("paused-step").hidden = step !== "paused";
      root.dataset.step = step;
      // Drawn for the first time (a load, a page switch): no motion.
      if (was) moveBetween(step, from);
    }
    if (stuck) {
      const [title, why] = pausedByUser ? ["paused", "why-system-controls"]
        : lostToOtherApp ? ["paused-by-phone", "why-other-app"]
        : playRefused ? ["paused", "why-needs-tap"]
        : ["paused-by-phone", "why-stopped"];
      byId("pause-title").textContent = say(title);
      byId("pause-why").textContent = say(why);
    }
    const connected = pc && pc.connectionState === "connected";
    const state = pc ? pc.connectionState : null;
    byId("connection").textContent = say(!pc ? "not-connected" : connected ? "connection-good"
      : state === "failed" ? "connection-lost" : state === "disconnected" ? "reconnecting" : "connecting");
  }

  // ---- This browser's card ------------------------------------------------------
  // On the listening view and on Activity: listening or not, then what
  // plays here (or played last), who said it and where else it plays.
  function showCards() {
    const cards = document.querySelectorAll("[data-now-card]");
    if (!cards.length || !known) return;
    const on = listening();
    const connected = pc && pc.connectionState === "connected";
    const link = pc ? pc.connectionState : null;
    const words = say(!on ? "not-listening" : !pc ? "connecting" : connected ? "listening"
      : link === "disconnected" ? "reconnecting" : "connecting");
    for (const card of cards) {
      card.classList.toggle("off", !on);
      card.classList.toggle("speaking", on && speaking);
      card.querySelector("[data-now-state]").textContent = words;
      card.querySelector("[data-listen-link]").hidden = on;
      const line = card.querySelector("[data-now-line]");
      const text = on && lastLine !== null ? lastLine : say("nothing-yet");
      if (line.textContent !== text) {
        line.textContent = text;
        line.classList.add("clamped");
        card.querySelector("[data-now-more]").textContent = say("show-all");
      }
      line.classList.toggle("quiet", !on || lastLine === null || !speaking);
      line.hidden = !on;
      const more = card.querySelector("[data-now-more]");
      more.hidden = !on || (line.classList.contains("clamped") && line.scrollHeight <= line.clientHeight + 1);
      card.querySelector("[data-now-meta]").textContent = !on || lastAt === null ? "" : lastAgent + " · " + since(lastAt);
      const also = card.querySelector("[data-now-also]");
      const names = on && speaking ? lastAlso : [];
      if (also.dataset.names !== names.join("\n")) {
        also.dataset.names = names.join("\n");
        also.replaceChildren(...names.map((name) => {
          const chip = document.createElement("li");
          chip.className = "chip";
          chip.textContent = name;
          return chip;
        }));
      }
      also.hidden = !names.length;
    }
    if (on && speaking) drawSoon();
  }
  document.addEventListener("click", (event) => {
    const more = event.target.closest?.("[data-now-more]");
    if (!more) return;
    const line = more.closest("[data-now-card]").querySelector("[data-now-line]");
    const open = line.classList.toggle("clamped") === false;
    more.textContent = say(open ? "show-less" : "show-all");
  });
  // The round button becomes the listening card: the card starts as the
  // circle, where the circle was, and opens to its own shape while its
  // words fade in. Going back, the circle eases in. Nothing moves when the
  // system asks for reduced motion.
  const EASE = "cubic-bezier(.2, 0, 0, 1)";
  function moveBetween(step, from) {
    if (!window.matchMedia || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const steps = { start: "start-step", listening: "listening-step", paused: "paused-step" };
    const shown = byId(steps[step]);
    if (!shown.animate) return;
    const card = shown.querySelector(".now-card");
    if (step === "listening" && from && card) {
      const to = card.getBoundingClientRect();
      // A card shorter than the circle starts scaled up, so it starts as
      // the whole circle; its words are still hidden then.
      const scale = Math.max(1, from.height / to.height);
      const side = Math.min(from.width, to.width) / scale;
      const x = (to.width - side) / 2, y = Math.max(0, (to.height - side) / 2);
      const dx = from.left + from.width / 2 - (to.left + to.width / 2);
      const dy = from.top + from.height / 2 - (to.top + to.height / 2);
      card.animate([
        { clipPath: `inset(${y}px ${x}px ${y}px ${x}px round ${side / 2}px)`, transform: `translate(${dx}px, ${dy}px) scale(${scale})` },
        { clipPath: "inset(0px 0px 0px 0px round 18px)", transform: "none" },
      ], { duration: 480, easing: "cubic-bezier(.3, 0, .1, 1)" });
      for (const part of card.children) {
        part.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, delay: 240, easing: "ease-out", fill: "backwards" });
      }
      for (const part of [...shown.children].filter((part) => part !== card)) {
        part.animate([{ opacity: 0, transform: "translateY(12px)" }, { opacity: 1, transform: "none" }], { duration: 260, delay: 200, easing: EASE, fill: "backwards" });
      }
      return;
    }
    shown.animate([{ opacity: 0, transform: "scale(.96)" }, { opacity: 1, transform: "none" }], { duration: 240, easing: EASE });
  }

  // ---- The bars ---------------------------------------------------------------
  // A spectrum-like picture of the speech, for the eye, not a measurement:
  // strongest in the low middle as speech is, each bar moving on its own,
  // all of it as loud as what arrives. The loudness is WebRTC's own level
  // for the incoming sound, from its statistics; the sound itself is never
  // routed through Web Audio, so playback can't depend on it (iOS stops
  // Web Audio whenever Safari leaves the foreground). Without a level, a
  // speaking pace stands in. Still while hidden, silent or reduced motion.
  const calm = window.matchMedia ? matchMedia("(prefers-reduced-motion: reduce)") : { matches: true };
  let drawing = 0;
  let loudness = 0;     // smoothed, 0..1
  let heard = null;     // the last level from the statistics, or null
  let polled = 0;
  const jitter = [];    // each bar's own wobble, renewed ten times a second
  const heights = [];
  function drawSoon() {
    if (!drawing && !calm.matches) drawing = requestAnimationFrame(drawBars);
  }
  function drawBars(now) {
    drawing = 0;
    const boxes = [...document.querySelectorAll("[data-now-card] [data-bars]")];
    if (!boxes.length) return;
    if (!speaking || !listening() || document.hidden || calm.matches) {
      for (const box of boxes) {
        box.classList.remove("live");
        for (const bar of box.children) bar.style.height = "";
      }
      heights.length = 0;
      return;
    }
    for (const box of boxes) box.classList.add("live");
    const bars = boxes[0].children;
    if (now - polled > 100) {
      polled = now;
      readLevel();
      for (let i = 0; i < bars.length; i++) jitter[i] = 0.35 + 0.65 * Math.random();
    }
    const t = now / 1000;
    const target = heard !== null ? heard : 0.5 + 0.3 * Math.sin(t * 8.5) * Math.sin(t * 2.1);
    loudness += (Math.max(0, target) - loudness) * 0.2;
    for (let i = 0; i < bars.length; i++) {
      const x = bars.length > 1 ? i / (bars.length - 1) : 0;
      const shape = 0.18 + 0.82 * Math.exp(-Math.pow((x - 0.3) / 0.33, 2));
      const goal = Math.min(1, loudness * 1.5 * shape * (jitter[i] ?? 1));
      heights[i] = (heights[i] ?? 0) + (goal - (heights[i] ?? 0)) * 0.3;
      const height = (5 + heights[i] * 35).toFixed(1) + "px";
      for (const box of boxes) if (box.children[i]) box.children[i].style.height = height;
    }
    drawing = requestAnimationFrame(drawBars);
  }
  async function readLevel() {
    if (!pc) return;
    try {
      (await pc.getStats()).forEach((stat) => {
        if (stat.type === "inbound-rtp" && stat.kind === "audio" && typeof stat.audioLevel === "number") {
          // A linear level: speech is around 0.05 to 0.3.
          heard = Math.min(1, Math.sqrt(stat.audioLevel) * 1.4);
        }
      });
    } catch (_) {}
  }
  document.addEventListener("visibilitychange", () => { if (!document.hidden && speaking) drawSoon(); });

  function since(at) {
    const minutes = Math.floor((Date.now() - at) / 60000);
    if (speaking || minutes < 1) return say("just-now");
    if (minutes >= 60) return say("over-an-hour-ago");
    try {
      return new Intl.RelativeTimeFormat(say.locale(), { style: "short" }).format(-minutes, "minute");
    } catch (_) {
      return say("minutes-ago", { minutes });
    }
  }

  // What this device is playing, while the view is showing and listening.
  let feed = null;
  let speaking = false;
  let lastLine = null;
  let lastAt = null;
  let lastAgent = "";
  let lastAlso = [];
  function follow() {
    const want = wanted && Boolean(document.querySelector("[data-now-card]")) && Boolean(window.EventSource);
    if (want === Boolean(feed)) return;
    if (feed) { feed.close(); feed = null; return; }
    feed = new EventSource("/listen/events?text=1");
    feed.addEventListener("now", (event) => {
      let now;
      try { now = JSON.parse(event.data); } catch (_) { return; }
      speaking = Boolean(now.id);
      if (now.id) {
        lastLine = now.line;
        lastAgent = now.agent || "";
        lastAlso = now.also || [];
        lastAt = Date.now();
      }
      showCards();
    });
  }

  function showLog() {
    const dialog = byId("log-dialog");
    if (dialog && dialog.open) byId("listen-log").textContent = log.length ? log.join("\n") : say("log-empty");
  }

  // Start here: the tap unlocks sound; a device switched off is switched
  // on again (signed in; otherwise it listens, as it did before).
  async function startHere() {
    unlock("listen tapped");
    stored.set("listening", "1");
    if (me && !me.enabled) {
      await switchDevice("on");
      await whoami();
    }
    start();
    show();
  }
  async function stopHere(why) {
    note(why);
    stored.set("listening", "0");
    stop();
    if (me) {
      await switchDevice("off");
      await whoami();
    }
  }
  async function switchDevice(action) {
    try {
      const body = new URLSearchParams({ action });
      const response = await fetch("/browsers/" + me.key, { method: "POST", body, credentials: "same-origin", redirect: "manual" });
      if (!response.ok && response.type !== "opaqueredirect") note("switching " + action + " failed: " + response.status);
    } catch (error) {
      note("switching " + action + " failed: " + error.message);
    }
  }

  document.addEventListener("click", (event) => {
    const target = event.target.closest ? event.target : null;
    if (!target) return;
    if (target.closest("#start")) startHere();
    else if (target.closest("#listen-stop")) stopHere("stop tapped");
    else if (target.closest("#resume")) {
      unlock("tap to resume");
      play("resume tap");
      show();
    } else if (target.closest("#open-log")) {
      byId("log-dialog").showModal();
      showLog();
    } else if (target.closest("#close-log") || target.id === "log-dialog") {
      byId("log-dialog").close();
    }
  });

  function play(why) {
    if (pausedByUser || !wanted) return;
    for (const [element, name] of [[speech, "speech"], [keepalive, "keep-alive"]]) {
      if (!element.paused) continue;
      if (!(element.srcObject || element.getAttribute("src"))) continue;
      element.play().then(() => { playRefused = false; playedHere = true; show(); }).catch((error) => {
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
    playedHere = true; // a tap: the browser lets this page play
    sentinel();
    if (!keepalive.getAttribute("src")) keepalive.src = keepAliveWav();
    if (!speech.srcObject) speech.srcObject = new MediaStream();
    for (const element of [speech, keepalive]) {
      element.play().catch(() => {});
    }
    mediaSession();
  }

  // ---- WebRTC ------------------------------------------------------------
  // The connection ends here: the server ends its session now, so Devices
  // shows this browser as offline at once.
  function bye(beacon) {
    if (!session) return;
    const body = new Blob([session], { type: "text/plain" });
    session = null;
    if (beacon && navigator.sendBeacon) navigator.sendBeacon("/listen/bye", body);
    else fetch("/listen/bye", { method: "POST", body, credentials: "same-origin", keepalive: true }).catch(() => {});
  }

  async function connect() {
    clearTimeout(disconnectTimer);
    if (pc) { pc.close(); bye(false); }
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
      session = response.headers.get("x-session");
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
    bye(false);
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

  // Opening the listening view is a tap: one that needs it plays again.
  document.addEventListener("click", (event) => {
    if (!event.target.closest?.("#listen-link, [data-listen-link]")) return;
    if (!wanted || soundNeed() === null) return;
    unlock("listen page opened");
    play("listen page opened");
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
  // Gone for good (not kept for Back): end the session now; a closed tab
  // that says nothing shows as offline once it has been quiet a while.
  addEventListener("pagehide", (event) => {
    report(true);
    if (!event.persisted && wanted) { pc?.close(); bye(true); }
  });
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
      for (const note of element.querySelectorAll(".this-browser-note, .this-browser-only")) note.hidden = !mine;
    }
    for (const button of document.querySelectorAll("button[data-this-browser-on]")) {
      button.hidden = Boolean(me && me.enabled);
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
    hint(me ? me.id : "");
    // Listening is one choice with the listening page: stopped there, it
    // stays stopped here until Listen.
    if (me && me.enabled && stored.get("listening", "1") !== "0") start();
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
    stored.set("listening", "1");
    // Already on, only stopped on the listening page: listen again.
    if (me && me.enabled && !join) {
      start();
      return;
    }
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
    if (action.value === "on") { unlock("switched on here"); stored.set("listening", "1"); }
    if (action.value === "off" || action.value === "remove") { stored.set("listening", "0"); stop(); }
  }, true);

  // Mark this browser before the swapped part is painted (afterSettle comes
  // a frame later, so the mark blinked on every live update).
  // The listening view and "This browser" are drawn from what this script
  // knows on the swap itself; whoami then checks with the server.
  document.addEventListener("htmx:afterSwap", () => {
    decorate();
    show();
  });
  document.addEventListener("htmx:afterSettle", (event) => {
    if (event.detail && event.detail.target && event.detail.target.id === "app-main") whoami();
  });
  // app.js redrew parts of Devices: mark this browser's card again.
  document.addEventListener("agent-speak:devices-redrawn", decorate);
  whoami();
})();
