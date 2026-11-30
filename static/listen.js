// The listening page (design.md §7; poc-findings.md rounds 5–7). One page for
// every browser engine: no user-agent or engine detection.
"use strict";

// A setup code arrives in the URL fragment, which never reaches the server's
// logs. Fill it in, then drop it from the address bar.
(function takeCode() {
  const match = location.hash.match(/^#code=([0-9A-Za-z-]+)$/);
  const field = document.getElementById("code");
  if (match && field) field.value = match[1];
  if (location.hash) history.replaceState(null, "", location.pathname);
})();

const root = document.getElementById("listen");
if (root) listen(root);

function listen(root) {
  const $ = (id) => document.getElementById(id);
  const speech = $("speech");
  const keepalive = $("keepalive");
  const startButton = $("start");
  const resumeButton = $("resume");
  const device = root.dataset.device;

  let pc = null;
  let wanted = false;
  let disconnectTimer = null;
  let lostToOtherApp = false;
  let playRefused = false;
  let pausedSince = null;
  let context = null;
  let bytes = 0;

  // A 10 s mono WAV looped next to WebRTC: a 15 Hz tone at −66 dBFS mean
  // power. Chromium freezes a hidden page 90 s after its last output above
  // −72.25 dBFS (unweighted mean power, so frequency doesn't matter to it);
  // on WebKit the loop keeps the page running while WebRTC is down, so it
  // reconnects in the background. At 15 Hz, −66 dBFS is tens of dB below the
  // hearing threshold even in headphones at full volume (white noise at this
  // level was audible). 10 s is exactly 150 cycles starting and ending at
  // zero, so the loop has no seam.
  // A sine of amplitude A has mean power A²/2 (of full scale²).
  function keepAliveWav() {
    const rate = 8000, samples = rate * 10, hz = 15;
    const amplitude = Math.sqrt(2 * Math.pow(10, -66 / 10)) * 32767;
    const buffer = new ArrayBuffer(44 + samples * 2), view = new DataView(buffer);
    const text = (offset, value) => [...value].forEach((ch, i) => view.setUint8(offset + i, ch.charCodeAt(0)));
    text(0, "RIFF"); view.setUint32(4, 36 + samples * 2, true); text(8, "WAVEfmt ");
    view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true);
    view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true); view.setUint16(32, 2, true);
    view.setUint16(34, 16, true); text(36, "data"); view.setUint32(40, samples * 2, true);
    for (let i = 0; i < samples; i++) view.setInt16(44 + i * 2, Math.round(Math.sin(2 * Math.PI * hz * i / rate) * amplitude), true);
    return URL.createObjectURL(new Blob([buffer], { type: "audio/wav" }));
  }

  // iOS reports another app taking the sound through AudioContext.state
  // ("interrupted"), not through the media elements. A silent context,
  // unlocked on the Listen tap, is the sentinel. Engines that never report
  // "interrupted" never show "Tap to resume".
  function sentinel() {
    const AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) return;
    if (!context) {
      context = new AC();
      context.onstatechange = () => {
        lostToOtherApp = context.state === "interrupted";
        show();
      };
      const node = context.createConstantSource ? context.createConstantSource() : context.createOscillator();
      const gain = context.createGain();
      gain.gain.value = 0;
      node.connect(gain).connect(context.destination);
      node.start();
    }
    context.resume().catch(() => {});
  }

  function show() {
    const connected = pc && pc.connectionState === "connected";
    const paused = wanted && speech.paused;
    if (paused && pausedSince === null) pausedSince = Date.now();
    if (!paused) pausedSince = null;
    const needsTap = lostToOtherApp || playRefused || (pausedSince !== null && Date.now() - pausedSince > 5000);
    let state, kind;
    if (!wanted) [state, kind] = ["Not listening", ""];
    else if (needsTap) [state, kind] = ["Needs a tap", "attention"];
    else if (connected) [state, kind] = ["Listening", "ready"];
    else [state, kind] = ["Connecting", ""];
    $("state").textContent = state;
    $("dot").className = "dot " + kind;
    startButton.hidden = wanted;
    resumeButton.hidden = !(wanted && needsTap);
    $("connection").textContent = pc ? pc.connectionState : "None";
    $("data").textContent = Math.round(bytes / 1000) + " KB";
  }

  function play(why) {
    for (const element of [speech, keepalive]) {
      if (!wanted || !element.paused) continue;
      if (!(element.srcObject || element.getAttribute("src"))) continue;
      element.play().then(() => { playRefused = false; show(); }).catch((error) => {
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
      show();
      clearTimeout(disconnectTimer);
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
        location.reload();
        return;
      }
      if (!response.ok) throw new Error(await response.text());
      if (peer !== pc) return;
      await peer.setRemoteDescription({ type: "answer", sdp: await response.text() });
    } catch (error) {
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
      navigator.mediaSession.setActionHandler("play", () => play("system play"));
      navigator.mediaSession.setActionHandler("pause", () => {
        speech.pause();
        keepalive.pause();
        show();
      });
    } catch (_) {}
    navigator.mediaSession.playbackState = "playing";
  }

  startButton.addEventListener("click", () => {
    wanted = true;
    sentinel();
    keepalive.src = keepAliveWav();
    // Start both elements on the tap itself, so they're unlocked.
    speech.srcObject = new MediaStream();
    play("tap");
    mediaSession();
    connect();
  });

  resumeButton.addEventListener("click", () => {
    lostToOtherApp = false;
    playRefused = false;
    pausedSince = null;
    if (context) context.resume().catch(() => {});
    play("resume tap");
    show();
  });

  // Recover by itself: after a system pause, and when the page comes back.
  for (const element of [speech, keepalive]) {
    element.addEventListener("pause", () => { show(); setTimeout(() => play("paused"), 1000); });
    element.addEventListener("playing", show);
  }
  document.addEventListener("resume", () => play("page resumed"));
  addEventListener("focus", () => play("focus"));
  document.addEventListener("visibilitychange", () => { if (!document.hidden) play("visible"); });

  setInterval(async () => {
    if (pc && !document.hidden) {
      try {
        (await pc.getStats()).forEach((report) => {
          if (report.type === "transport") bytes = (report.bytesReceived || 0) + (report.bytesSent || 0);
        });
      } catch (_) {}
    }
    show();
  }, 1000);
  show();
}
