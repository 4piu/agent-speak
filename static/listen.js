// The listening page (design.md §7; poc-findings.md rounds 5–7). One page for
// every browser engine: no user-agent or engine detection.
"use strict";

// A setup code arrives in the URL fragment, which never reaches the server's
// logs. Fill it in, then drop it from the address bar.
(function takeCode() {
  const match = location.hash.match(/^#code=([0-9A-Za-z-]+)$/);
  const field = document.getElementById("code");
  // Arrived on the sign-in form: the code form is one step over.
  if (match && !field && !document.getElementById("listen") && document.getElementById("username")) {
    location.replace("/listen?with=code" + location.hash);
    return;
  }
  if (match && field) field.value = match[1];
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
})();

// Saved on this phone only.
const stored = {
  get(key, fallback) { try { return localStorage.getItem("agent-speak-" + key) ?? fallback; } catch (_) { return fallback; } },
  set(key, value) { try { localStorage.setItem("agent-speak-" + key, value); } catch (_) {} },
};

const root = document.getElementById("listen");
if (root) listen(root);

function listen(root) {
  const $ = (id) => document.getElementById(id);
  const speech = $("speech");
  const keepalive = $("keepalive");
  const startButton = $("start");
  const resumeButton = $("resume");
  const device = root.dataset.device;
  const nowCard = root.querySelector(".now-card");

  // Main and Settings are views of one page, so listening never stops.
  for (const button of root.querySelectorAll("[data-show-view]")) {
    button.addEventListener("click", () => {
      for (const view of root.querySelectorAll("[data-view]")) view.hidden = view.dataset.view !== button.dataset.showView;
      scrollTo(0, 0);
      showLog();
    });
  }

  // Settings: show what's said.
  let showText = stored.get("show-text", "1") === "1";
  const textSwitch = $("show-text");
  textSwitch.setAttribute("aria-checked", String(showText));
  textSwitch.addEventListener("click", () => {
    showText = !showText;
    stored.set("show-text", showText ? "1" : "0");
    textSwitch.setAttribute("aria-checked", String(showText));
    if (!showText) { lastLine = null; $("now-line").textContent = "What's said isn't shown on this device."; }
    follow();
  });

  // "Added 12 Nov": the device's own date, in this browser's language.
  for (const time of root.querySelectorAll("time[data-epoch]")) {
    const date = new Date(Number(time.dataset.epoch) * 1000);
    time.textContent = date.toLocaleDateString([], { day: "numeric", month: "short" });
    time.setAttribute("datetime", date.toISOString());
  }

  // Remove this device: asks once, on the page (no browser dialog).
  $("forget").addEventListener("click", () => { $("forget").hidden = true; $("forget-confirm").hidden = false; });
  $("forget-cancel").addEventListener("click", () => { $("forget").hidden = false; $("forget-confirm").hidden = true; });

  // What this device is playing, from the server, while listening.
  let feed = null;
  let lastLine = null;
  let lastAt = null;
  let lastAgent = "";
  function follow() {
    if (feed) { feed.close(); feed = null; }
    if (!wanted || !window.EventSource) return;
    feed = new EventSource("/listen/events?text=" + (showText ? "1" : "0"));
    feed.addEventListener("now", (event) => {
      let now;
      try { now = JSON.parse(event.data); } catch (_) { return; }
      nowCard.classList.toggle("speaking", Boolean(now.id));
      if (now.id) {
        lastLine = now.line;
        lastAgent = now.agent || "";
        lastAt = Date.now();
        $("now-line").textContent = lastLine;
      }
      meta();
    });
  }
  function meta() {
    if (lastAt === null) { $("now-meta").textContent = ""; return; }
    const minutes = Math.floor((Date.now() - lastAt) / 60000);
    const when = nowCard.classList.contains("speaking") || minutes < 1 ? "just now"
      : minutes < 60 ? minutes + " min ago" : "over an hour ago";
    $("now-meta").textContent = lastAgent + " · " + when;
  }

  // Data today, kept on this phone.
  let counted = 0;
  function countData(total) {
    const day = new Date().toDateString();
    let today = { day, bytes: 0 };
    try { const saved = JSON.parse(stored.get("data", "null")); if (saved && saved.day === day) today = saved; } catch (_) {}
    if (total > counted) today.bytes += total - counted;
    counted = total;
    stored.set("data", JSON.stringify(today));
    const kb = today.bytes / 1000;
    $("data").textContent = kb >= 1000 ? (kb / 1000).toFixed(1) + " MB" : Math.round(kb) + " KB";
  }

  // The connection log, on this phone; the server gets it in batches.
  const log = [];
  function showLog() {
    const element = $("log");
    if (element && !element.closest("details").open) return;
    element.textContent = log.length ? log.join("\n") : "Nothing yet.";
  }
  $("diagnostics").addEventListener("toggle", showLog);

  let pc = null;
  let wanted = false;
  let disconnectTimer = null;
  let lostToOtherApp = false;
  let playRefused = false;
  let pausedSince = null;
  let context = null;
  let bytes = 0;
  let pausedByUser = false;

  // Diagnostics go to the server log (no SDP, no secrets), batched.
  const events = [];
  let reported = null;
  function note(text) {
    const line = new Date().toISOString().slice(11, 19) + " " + text;
    events.push(line);
    if (events.length > 50) events.shift();
    log.push(line);
    if (log.length > 200) log.shift();
    showLog();
  }
  function pageState() {
    if (pausedByUser) return "paused";
    return needsTap() ? "needs_tap" : "ready";
  }
  // Report state changes at once, and diagnostics every 30 s.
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

  // A 10 s mono WAV looped next to WebRTC: a 15 Hz tone at −66 dBFS mean
  // power. Chromium freezes a hidden page 90 s after its last output above
  // −72.25 dBFS (unweighted mean power, so frequency doesn't matter to it);
  // on WebKit the loop keeps the page running while WebRTC is down, so it
  // reconnects in the background. At 15 Hz, −66 dBFS is tens of dB below the
  // hearing threshold even in headphones at full volume (white noise at this
  // level was audible). 10 s is exactly 150 cycles starting and ending at
  // zero, so the loop has no seam.
  // A sine of amplitude A has mean power A²/2 (of full scale²).
  // The keep-alive tone's level: −66 dBFS, tested on Android (poc-findings.md
  // round 4: 23 min hidden and locked, no freeze, nothing heard).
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

  // Needs a tap: play() was refused, audio stayed paused for over 5 s, or
  // another app took over (design.md §7). A pause with retries running isn't.
  function needsTap() {
    return lostToOtherApp || playRefused || (pausedSince !== null && Date.now() - pausedSince > 5000);
  }

  function show() {
    const connected = pc && pc.connectionState === "connected";
    const paused = wanted && !pausedByUser && speech.paused;
    if (paused && pausedSince === null) pausedSince = Date.now();
    if (!paused) pausedSince = null;
    const stuck = wanted && (pausedByUser || needsTap());
    $("start-step").hidden = wanted;
    $("listening-step").hidden = !wanted || stuck;
    $("paused-step").hidden = !stuck;
    if (stuck) {
      const [title, why] = pausedByUser ? ["Paused", "Paused from the lock screen or headphones."]
        : lostToOtherApp ? ["Paused by your phone", "Another app took over the sound."]
        : playRefused ? ["Needs a tap", "The browser stopped the sound until you tap."]
        : ["Paused by your phone", "The sound stopped."];
      $("pause-title").textContent = title;
      $("pause-why").textContent = why;
    }
    const state = !pc ? "Connecting" : connected ? "Listening"
      : pc.connectionState === "disconnected" ? "Reconnecting" : "Connecting";
    $("state").textContent = state;
    $("connection").textContent = !pc ? "Not connected" : connected ? "Good"
      : pc.connectionState === "failed" ? "Lost" : pc.connectionState === "disconnected" ? "Reconnecting" : "Connecting";
    if (wanted && pageState() !== reported) report(false);
    meta();
  }

  function play(why) {
    if (pausedByUser) return;
    for (const [element, name] of [[speech, "speech"], [keepalive, "keep-alive"]]) {
      if (!wanted || !element.paused) continue;
      if (!(element.srcObject || element.getAttribute("src"))) continue;
      element.play().then(() => { playRefused = false; show(); }).catch((error) => {
        note(`${name}: play() failed after ${why}: ${error.name}`);
        if (error.name === "NotAllowedError") playRefused = true;
        show();
      });
    }
  }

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
      show();
      clearTimeout(disconnectTimer);
      // A new connection starts as Ready on the server; say how this page
      // really is (it may already need a tap).
      if (peer.connectionState === "connected") { reported = null; report(false); }
      if (peer.connectionState === "failed") reconnect();
      // Disconnected can recover by itself; rebuild if it doesn't in 8 s.
      if (peer.connectionState === "disconnected") disconnectTimer = setTimeout(reconnect, 8000);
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
      if (response.status === 401) {
        // The device was removed: back to the setup forms.
        location.replace("/listen");
        return;
      }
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

  function mediaSession() {
    if (!("mediaSession" in navigator)) return;
    navigator.mediaSession.metadata = new MediaMetadata({ title: "Agent Speak", artist: device });
    try {
      // Pausing from the lock screen detaches the device: agents see it as
      // not listening until Play.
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

  startButton.addEventListener("click", () => {
    wanted = true;
    note("listen tapped");
    sentinel();
    keepalive.src = keepAliveWav();
    // Start both elements on the tap itself, so they're unlocked.
    speech.srcObject = new MediaStream();
    play("tap");
    mediaSession();
    connect();
    follow();
    show();
  });

  // Stop listening: agents see this device as not listening.
  $("stop").addEventListener("click", () => {
    note("stop tapped");
    wanted = false;
    clearTimeout(disconnectTimer);
    if (pc) { pc.close(); pc = null; }
    follow();
    speech.pause();
    speech.srcObject = null;
    keepalive.pause();
    keepalive.removeAttribute("src");
    nowCard.classList.remove("speaking");
    if ("mediaSession" in navigator) navigator.mediaSession.playbackState = "none";
    show();
  });

  resumeButton.addEventListener("click", () => {
    note("tap to resume");
    pausedByUser = false;
    lostToOtherApp = false;
    playRefused = false;
    pausedSince = null;
    if (context) context.resume().catch(() => {});
    play("resume tap");
    show();
  });

  // Recover by itself: after a system pause, and when the page comes back.
  // The system pausing the speech element means another app took the sound
  // (iOS, poc-findings.md rounds 6 and 8); a lock never pauses it, and
  // Android pauses only the keep-alive. iOS may then report it playing again
  // while it stays silent, so it needs a tap until one comes.
  for (const element of [speech, keepalive]) {
    element.addEventListener("pause", () => {
      if (!pausedByUser) note((element === speech ? "speech" : "keep-alive") + " paused by the system");
      if (wanted && !pausedByUser && element === speech) lostToOtherApp = true;
      show();
      setTimeout(() => play("paused"), 1000);
    });
    element.addEventListener("playing", show);
  }
  document.addEventListener("resume", () => { note("page resumed"); play("page resumed"); });
  document.addEventListener("freeze", () => { note("page frozen"); report(true); });
  addEventListener("focus", () => play("focus"));
  addEventListener("pagehide", () => report(true));
  document.addEventListener("visibilitychange", () => {
    note("visibility: " + document.visibilityState);
    if (!document.hidden) play("visible");
  });
  setInterval(() => { if (events.length) report(false); }, 30000);

  setInterval(async () => {
    if (pc && !document.hidden) {
      try {
        (await pc.getStats()).forEach((report) => {
          if (report.type === "transport") bytes = (report.bytesReceived || 0) + (report.bytesSent || 0);
        });
      } catch (_) {}
      countData(bytes);
    }
    show();
  }, 1000);
  show();
}
