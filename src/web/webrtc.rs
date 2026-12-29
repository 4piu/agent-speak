//! Receive-only WebRTC for browser devices, with str0m.
//!
//! Every session shares one UDP socket. The server is an ICE-lite peer, so
//! the browser does the checks, and each datagram goes to the session whose
//! ICE credentials or nominated address it matches; anything else, such as
//! a STUN request with unknown credentials, is dropped unanswered. One
//! thread drives the socket and every session, writing each device's shared
//! Opus packets (`playback::stream`) to that device's sessions.
//!
//! Where UDP is blocked, browsers fall back to ICE-TCP (RFC 6544): each
//! session also offers a passive TCP candidate on one shared TCP port, and
//! the browser connects to it. Each connection carries RFC 4571 frames (a
//! two-byte length, then the datagram) and is routed like UDP. A connection
//! no session claims within `UNCLAIMED_TCP` is closed.
//!
//! Liveness, from the prototype: ICE-lite marks a pair
//! dead after 15 s without a browser check, but a backgrounded tab can
//! resume, so a session only closes after nothing has arrived from the
//! browser for `silence` and then a further `grace` period.

use std::{
    collections::HashMap,
    io::{ErrorKind, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig,
    change::SdpOffer,
    format::Codec,
    media::{Frequency, MediaTime, Mid},
    net::{Protocol, Receive, TcpType, Transmit},
};
use thiserror::Error;
use tokio::sync::{
    broadcast::{self, error::TryRecvError},
    oneshot,
};

use crate::playback::stream::{DeviceStreams, Packet};

/// The largest SDP offer accepted; a browser's is a few KiB.
pub const MAXIMUM_OFFER_BYTES: usize = 64 * 1024;
/// Sessions one device may hold; a new one replaces the oldest. iOS opens
/// two, and a reload opens another before the old one times out.
pub const MAXIMUM_DEVICE_SESSIONS: usize = 4;
/// Sessions the whole server may hold.
pub const MAXIMUM_SESSIONS: usize = 64;
/// The longest the socket thread waits before writing queued packets.
const TICK: Duration = Duration::from_millis(10);
/// Open ICE-TCP connections the server accepts.
pub const MAXIMUM_TCP_CONNECTIONS: usize = 128;
/// Connections from one address that no session has claimed yet.
pub const MAXIMUM_UNCLAIMED_PER_ADDRESS: usize = 8;
/// A TCP connection whose first frames no session claims is closed.
const UNCLAIMED_TCP: Duration = Duration::from_secs(10);
/// The largest RFC 4571 frame accepted; datagrams here stay under 1.5 KiB.
const MAXIMUM_TCP_FRAME: usize = 4_096;
/// Unsent bytes a TCP connection may build up before it's dropped.
const MAXIMUM_TCP_BACKLOG: usize = 256 * 1024;

/// When a quiet session is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LivenessLimits {
    /// Nothing heard for this long and the device shows as offline (a
    /// closed tab often says nothing); the session stays open until it
    /// closes. Three missed ICE consent checks.
    pub quiet: Duration,
    /// Nothing from the browser for this long is trouble. Browsers send
    /// ICE consent checks every few seconds.
    pub silence: Duration,
    /// Trouble lasting this long closes the session.
    pub grace: Duration,
}

impl Default for LivenessLimits {
    fn default() -> Self {
        Self {
            quiet: Duration::from_secs(15),
            silence: Duration::from_secs(30),
            grace: Duration::from_secs(120),
        }
    }
}

/// What `serve` was asked for; the rest follows the web listener.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebRtcOptions {
    /// UDP port; by default the same number as the first web listener.
    pub port: Option<u16>,
    /// ICE-TCP port; by default the UDP port + 1.
    pub tcp_port: Option<u16>,
    /// `--webrtc-address`: offered to browsers instead of a local address.
    pub addresses: Vec<IpAddr>,
}

impl WebRtcOptions {
    /// The socket shares the first web listener's IP (and, by default, port).
    pub fn config(&self, web: SocketAddr) -> WebRtcConfig {
        let udp = self.port.unwrap_or(web.port());
        // Port 0 (any free port) stays 0 for TCP too.
        let tcp = self
            .tcp_port
            .unwrap_or(if udp == 0 { 0 } else { udp.saturating_add(1) });
        WebRtcConfig {
            bind: SocketAddr::new(web.ip(), udp),
            tcp_bind: SocketAddr::new(web.ip(), tcp),
            addresses: self.addresses.clone(),
            liveness: LivenessLimits::default(),
        }
    }
}

/// Where the shared socket listens and what browsers are told to reach.
#[derive(Clone, Debug)]
pub struct WebRtcConfig {
    pub bind: SocketAddr,
    pub tcp_bind: SocketAddr,
    /// Addresses offered to browsers, with the socket's port. Empty means
    /// the bound address, or, when bound to every interface, the server's
    /// address on the route back to each browser.
    pub addresses: Vec<IpAddr>,
    pub liveness: LivenessLimits,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OfferError {
    #[error("{0}")]
    Invalid(String),
    #[error("too many audio sessions are open")]
    Busy,
    #[error("audio sessions aren't available: {0}")]
    Unavailable(String),
}

enum Command {
    Offer {
        device: i64,
        offer: String,
        peer: IpAddr,
        reply: oneshot::Sender<Result<Answer, OfferError>>,
    },
    /// The page closed: end its session now rather than wait for silence.
    Close { device: i64, session: u64 },
}

/// The server's SDP answer and the session it opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub session: u64,
    pub sdp: String,
}

/// The shared WebRTC socket and its sessions; stopped when dropped.
pub struct WebRtcHub {
    commands: Sender<Command>,
    local: SocketAddr,
    tcp_local: SocketAddr,
    sessions: Arc<Mutex<HashMap<i64, usize>>>,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl WebRtcHub {
    pub fn start(config: WebRtcConfig, streams: DeviceStreams) -> std::io::Result<Self> {
        static CRYPTO: Once = Once::new();
        CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());

        let socket = UdpSocket::bind(config.bind)?;
        let local = socket.local_addr()?;
        let tcp = TcpListener::bind(config.tcp_bind)?;
        tcp.set_nonblocking(true)?;
        let tcp_local = tcp.local_addr()?;
        let (commands, receiver) = crossbeam_channel::unbounded();
        let sessions = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            socket,
            local,
            tcp,
            tcp_local,
            links: Vec::new(),
            addresses: config.addresses,
            liveness: config.liveness,
            streams,
            commands: receiver,
            sessions: Vec::new(),
            counts: sessions.clone(),
            stop: stop.clone(),
            next_id: 0,
        };
        let join = thread::Builder::new()
            .name("agent-speak-webrtc".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            commands,
            local,
            tcp_local,
            sessions,
            stop,
            join: Mutex::new(Some(join)),
        })
    }

    /// The shared UDP socket's address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// The shared ICE-TCP listener's address.
    pub fn tcp_local_addr(&self) -> SocketAddr {
        self.tcp_local
    }

    /// Answer a browser device's offer and start its session.
    pub async fn offer(
        &self,
        device: i64,
        offer: String,
        peer: IpAddr,
    ) -> Result<Answer, OfferError> {
        validate_offer(&offer)?;
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::Offer {
                device,
                offer,
                peer,
                reply,
            })
            .map_err(|_| OfferError::Unavailable("the WebRTC thread stopped".into()))?;
        answer
            .await
            .map_err(|_| OfferError::Unavailable("the WebRTC thread stopped".into()))?
    }

    /// End one of a device's sessions: its page has closed. A session of
    /// another device is left alone.
    pub fn close(&self, device: i64, session: u64) {
        let _ = self.commands.send(Command::Close { device, session });
    }

    /// Open sessions for a device.
    pub fn sessions(&self, device: i64) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&device)
            .copied()
            .unwrap_or(0)
    }
}

impl Drop for WebRtcHub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = join.join();
        }
    }
}

/// Accept only what a listening page sends: one receive-only audio section.
/// Codecs are checked after negotiation (Opus only).
pub fn validate_offer(offer: &str) -> Result<(), OfferError> {
    let invalid = |reason: &str| Err(OfferError::Invalid(reason.into()));
    if offer.len() > MAXIMUM_OFFER_BYTES {
        return invalid("the offer is too large");
    }
    let lines: Vec<&str> = offer.lines().map(str::trim_end).collect();
    let media: Vec<&&str> = lines.iter().filter(|line| line.starts_with("m=")).collect();
    match media.as_slice() {
        [only] if only.starts_with("m=audio ") => {}
        [_] => return invalid("only audio is accepted"),
        _ => return invalid("the offer must have exactly one audio section"),
    }
    if lines
        .iter()
        .any(|line| matches!(*line, "a=sendrecv" | "a=sendonly" | "a=inactive"))
    {
        return invalid("the audio section must be receive-only");
    }
    if !lines.contains(&"a=recvonly") {
        return invalid("the audio section must be receive-only");
    }
    Ok(())
}

/// Whether a quiet session should close.
#[derive(Clone, Copy, Debug)]
struct Liveness {
    limits: LivenessLimits,
    last_heard: Instant,
    trouble_since: Option<Instant>,
}

impl Liveness {
    fn new(limits: LivenessLimits, now: Instant) -> Self {
        Self {
            limits,
            last_heard: now,
            trouble_since: None,
        }
    }

    /// Anything from the browser: it's alive, whatever happened before.
    fn heard(&mut self, now: Instant) {
        self.last_heard = now;
        self.trouble_since = None;
    }

    /// Not heard for a while: the page is likely gone, so its device shows
    /// as offline.
    fn quiet(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_heard) > self.limits.quiet
    }

    fn ice_disconnected(&mut self, now: Instant) {
        self.trouble_since.get_or_insert(now);
    }

    fn expired(&mut self, now: Instant) -> bool {
        let quiet_until = self.last_heard + self.limits.silence;
        if now > quiet_until {
            self.trouble_since.get_or_insert(quiet_until);
        }
        self.trouble_since
            .is_some_and(|since| now.saturating_duration_since(since) > self.limits.grace)
    }
}

struct Session {
    id: u64,
    device: i64,
    rtc: Rtc,
    /// Our candidate addresses; a datagram is handed to str0m as if it
    /// arrived at the one of its protocol and family.
    locals: Vec<(Protocol, SocketAddr)>,
    packets: broadcast::Receiver<Packet>,
    mid: Option<Mid>,
    liveness: Liveness,
    /// The protocol the browser was last heard on.
    heard_on: Option<Protocol>,
    /// Not heard for the quiet limit.
    quiet: bool,
}

impl Session {
    fn local_for(&self, proto: Protocol, source: SocketAddr) -> Option<SocketAddr> {
        let mut candidates = self.locals.iter().filter(|(of, _)| *of == proto);
        let first = candidates.clone().next().map(|(_, local)| *local);
        candidates
            .find(|(_, local)| local.is_ipv4() == source.is_ipv4())
            .map(|(_, local)| *local)
            .or(first)
    }

    /// Advance timers, write queued packets and send what str0m produced.
    /// Returns whether the session stays open.
    fn pump(&mut self, now: Instant, send: &mut dyn FnMut(Transmit)) -> bool {
        if self.rtc.handle_input(Input::Timeout(now)).is_err() {
            return false;
        }
        loop {
            match self.packets.try_recv() {
                Ok(packet) => self.write(&packet, now),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Lagged(_)) => continue,
                // The device was removed.
                Err(TryRecvError::Closed) => return false,
            }
        }
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(_)) => break,
                Ok(Output::Transmit(transmit)) => send(transmit),
                Ok(Output::Event(event)) => match event {
                    Event::MediaAdded(added) => self.mid = Some(added.mid),
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        self.liveness.ice_disconnected(now);
                    }
                    _ => {}
                },
                Err(error) => {
                    tracing::debug!(session = self.id, %error, "WebRTC session failed");
                    return false;
                }
            }
        }
        self.rtc.is_alive() && !self.liveness.expired(now)
    }

    fn write(&mut self, packet: &Packet, now: Instant) {
        if !self.rtc.is_connected() {
            return;
        }
        let Some(mid) = self.mid else { return };
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        let Some(pt) = writer
            .payload_params()
            .find(|params| params.spec().codec == Codec::Opus)
            .map(|params| params.pt())
        else {
            return;
        };
        let time = MediaTime::new(packet.timestamp, Frequency::FORTY_EIGHT_KHZ);
        if let Err(error) = writer.write(pt, now, time, packet.payload.to_vec()) {
            tracing::debug!(session = self.id, %error, "WebRTC packet not written");
        }
    }
}

/// A v4 destination on a dual-stack v6 socket is written v4-mapped.
fn for_socket(socket: &UdpSocket, destination: SocketAddr) -> SocketAddr {
    match (socket.local_addr(), destination) {
        (Ok(SocketAddr::V6(_)), SocketAddr::V4(v4)) => {
            SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port())
        }
        _ => destination,
    }
}

/// One browser's ICE-TCP connection, framed per RFC 4571.
struct TcpLink {
    stream: TcpStream,
    peer: SocketAddr,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
    opened: Instant,
    last_heard: Instant,
    claimed: bool,
    closed: bool,
}

impl TcpLink {
    /// Read what has arrived; complete frames are appended to `frames`.
    fn read(&mut self, frames: &mut Vec<Vec<u8>>) {
        let mut buffer = [0_u8; 4_096];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    self.closed = true;
                    return;
                }
                Ok(length) => {
                    self.inbox.extend_from_slice(&buffer[..length]);
                    while self.inbox.len() >= 2 {
                        let size = usize::from(u16::from_be_bytes([self.inbox[0], self.inbox[1]]));
                        if size > MAXIMUM_TCP_FRAME {
                            self.closed = true;
                            return;
                        }
                        if self.inbox.len() < 2 + size {
                            break;
                        }
                        frames.push(self.inbox[2..2 + size].to_vec());
                        self.inbox.drain(..2 + size);
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.closed = true;
                    return;
                }
            }
        }
    }

    fn send(&mut self, datagram: &[u8]) {
        let Ok(size) = u16::try_from(datagram.len()) else {
            return;
        };
        if self.outbox.len() + datagram.len() > MAXIMUM_TCP_BACKLOG {
            // The browser isn't reading; it'll reconnect if it's still there.
            self.closed = true;
            return;
        }
        self.outbox.extend_from_slice(&size.to_be_bytes());
        self.outbox.extend_from_slice(datagram);
        self.flush();
    }

    fn flush(&mut self) {
        while !self.outbox.is_empty() {
            match self.stream.write(&self.outbox) {
                Ok(0) => {
                    self.closed = true;
                    return;
                }
                Ok(written) => {
                    self.outbox.drain(..written);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.closed = true;
                    return;
                }
            }
        }
    }
}

struct Worker {
    socket: UdpSocket,
    local: SocketAddr,
    tcp: TcpListener,
    tcp_local: SocketAddr,
    links: Vec<TcpLink>,
    addresses: Vec<IpAddr>,
    liveness: LivenessLimits,
    streams: DeviceStreams,
    commands: Receiver<Command>,
    sessions: Vec<Session>,
    counts: Arc<Mutex<HashMap<i64, usize>>>,
    stop: Arc<AtomicBool>,
    next_id: u64,
}

impl Worker {
    fn run(mut self) {
        let mut buffer = vec![0_u8; 2_048];
        while !self.stop.load(Ordering::Relaxed) {
            while let Ok(command) = self.commands.try_recv() {
                match command {
                    Command::Offer {
                        device,
                        offer,
                        peer,
                        reply,
                    } => {
                        let _ = reply.send(self.accept(device, &offer, peer));
                    }
                    Command::Close { device, session } => self.close(device, session),
                }
            }

            let now = Instant::now();
            let before = self.sessions.len();
            let socket = &self.socket;
            let links = &mut self.links;
            let mut send = |transmit: Transmit| match transmit.proto {
                Protocol::Tcp => {
                    if let Some(link) = links
                        .iter_mut()
                        .find(|link| link.peer == transmit.destination && !link.closed)
                    {
                        link.send(&transmit.contents);
                    }
                }
                _ => {
                    let destination = for_socket(socket, transmit.destination);
                    let _ = socket.send_to(&transmit.contents, destination);
                }
            };
            self.sessions
                .retain_mut(|session| session.pump(now, &mut send));
            if self.sessions.len() != before {
                self.publish_counts();
            }
            self.publish_quiet(now, self.sessions.len() != before);
            self.serve_tcp(now);

            let _ = self.socket.set_read_timeout(Some(TICK));
            match self.socket.recv_from(&mut buffer) {
                Ok((length, source)) => {
                    self.route(&buffer[..length], source, Protocol::Udp);
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(error) => {
                    // ICMP errors from a vanished peer surface here on some
                    // platforms; they don't concern the other sessions.
                    tracing::debug!(%error, "WebRTC socket receive failed");
                }
            }
        }
    }

    /// Accept, read, write and expire ICE-TCP connections.
    fn serve_tcp(&mut self, now: Instant) {
        loop {
            match self.tcp.accept() {
                Ok((stream, peer)) => {
                    let unclaimed_here = self
                        .links
                        .iter()
                        .filter(|link| !link.claimed && link.peer.ip() == peer.ip().to_canonical())
                        .count();
                    if self.links.len() >= MAXIMUM_TCP_CONNECTIONS
                        || unclaimed_here >= MAXIMUM_UNCLAIMED_PER_ADDRESS
                        || stream.set_nonblocking(true).is_err()
                    {
                        continue;
                    }
                    let _ = stream.set_nodelay(true);
                    self.links.push(TcpLink {
                        stream,
                        peer: SocketAddr::new(peer.ip().to_canonical(), peer.port()),
                        inbox: Vec::new(),
                        outbox: Vec::new(),
                        opened: now,
                        last_heard: now,
                        claimed: false,
                        closed: false,
                    });
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    tracing::debug!(%error, "ICE-TCP accept failed");
                    break;
                }
            }
        }
        let mut frames = Vec::new();
        for index in 0..self.links.len() {
            self.links[index].read(&mut frames);
            let peer = self.links[index].peer;
            for frame in frames.drain(..) {
                if self.route(&frame, peer, Protocol::Tcp) {
                    let link = &mut self.links[index];
                    link.claimed = true;
                    link.last_heard = now;
                }
            }
            self.links[index].flush();
        }
        let idle = self.liveness.silence + self.liveness.grace;
        self.links.retain(|link| {
            !link.closed
                && (link.claimed || now.duration_since(link.opened) < UNCLAIMED_TCP)
                && now.duration_since(link.last_heard) < idle
        });
    }

    /// Hand a datagram to the session it belongs to, or drop it. Returns
    /// whether a session took it.
    fn route(&mut self, datagram: &[u8], source: SocketAddr, proto: Protocol) -> bool {
        let source = SocketAddr::new(source.ip().to_canonical(), source.port());
        let now = Instant::now();
        for session in &mut self.sessions {
            let Some(destination) = session.local_for(proto, source) else {
                continue;
            };
            let Ok(contents) = datagram.try_into() else {
                return false;
            };
            let input = Input::Receive(
                now,
                Receive {
                    proto,
                    source,
                    destination,
                    contents,
                },
            );
            if session.rtc.accepts(&input) {
                session.liveness.heard(now);
                if session.heard_on != Some(proto) {
                    session.heard_on = Some(proto);
                    self.streams.set_route(
                        session.device,
                        Some(if proto == Protocol::Tcp { "tcp" } else { "udp" }),
                    );
                }
                let _ = session.rtc.handle_input(input);
                return true;
            }
        }
        false
    }

    fn close(&mut self, device: i64, session: u64) {
        let Some(index) = self
            .sessions
            .iter()
            .position(|open| open.id == session && open.device == device)
        else {
            return;
        };
        let mut closed = self.sessions.remove(index);
        closed.rtc.disconnect();
        self.publish_counts();
        self.publish_quiet(Instant::now(), true);
    }

    /// A device none of whose sessions has been heard lately shows as
    /// offline, while the sessions wait out their grace period.
    fn publish_quiet(&mut self, now: Instant, changed: bool) {
        let mut changed = changed;
        for session in &mut self.sessions {
            let quiet = session.liveness.quiet(now);
            if quiet != session.quiet {
                session.quiet = quiet;
                changed = true;
            }
        }
        if !changed {
            return;
        }
        let mut devices: HashMap<i64, bool> = HashMap::new();
        for session in &self.sessions {
            *devices.entry(session.device).or_insert(true) &= session.quiet;
        }
        for (device, quiet) in devices {
            self.streams.set_quiet(device, quiet);
        }
    }

    fn accept(&mut self, device: i64, offer: &str, peer: IpAddr) -> Result<Answer, OfferError> {
        validate_offer(offer)?;
        let replacing = self
            .sessions
            .iter()
            .filter(|session| session.device == device)
            .count()
            >= MAXIMUM_DEVICE_SESSIONS;
        if !replacing && self.sessions.len() >= MAXIMUM_SESSIONS {
            return Err(OfferError::Busy);
        }
        let offer = SdpOffer::from_sdp_string(offer)
            .map_err(|error| OfferError::Invalid(format!("the offer isn't valid SDP: {error}")))?;
        let mut rtc = RtcConfig::new()
            .set_ice_lite(true)
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        let mut locals = Vec::new();
        for ip in self.candidate_addresses(peer) {
            let udp = SocketAddr::new(ip, self.local.port());
            let tcp = SocketAddr::new(ip, self.tcp_local.port());
            let candidates = [
                Candidate::host(udp, "udp"),
                Candidate::builder()
                    .tcp()
                    .host(tcp)
                    .tcptype(TcpType::Passive)
                    .build(),
            ];
            for candidate in candidates {
                let candidate = candidate
                    .map_err(|error| OfferError::Unavailable(format!("candidate {ip}: {error}")))?;
                rtc.add_local_candidate(candidate);
            }
            locals.push((Protocol::Udp, udp));
            locals.push((Protocol::Tcp, tcp));
        }
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|error| OfferError::Invalid(format!("the offer can't be answered: {error}")))?
            .to_sdp_string();
        if !answer.to_ascii_lowercase().contains("opus/48000") {
            return Err(OfferError::Invalid("the offer doesn't accept Opus".into()));
        }
        let packets = self
            .streams
            .subscribe(device)
            .map_err(|error| OfferError::Unavailable(error.to_string()))?;
        if replacing
            && let Some(oldest) = self
                .sessions
                .iter()
                .position(|session| session.device == device)
        {
            let mut old = self.sessions.remove(oldest);
            old.rtc.disconnect();
        }
        self.next_id += 1;
        self.sessions.push(Session {
            id: self.next_id,
            device,
            rtc,
            locals,
            packets,
            mid: None,
            liveness: Liveness::new(self.liveness, Instant::now()),
            heard_on: None,
            quiet: false,
        });
        self.publish_counts();
        Ok(Answer {
            session: self.next_id,
            sdp: answer,
        })
    }

    fn candidate_addresses(&self, peer: IpAddr) -> Vec<IpAddr> {
        if !self.addresses.is_empty() {
            return self.addresses.clone();
        }
        let bound = self.local.ip();
        if !bound.is_unspecified() {
            return vec![bound];
        }
        let peer = peer.to_canonical();
        let any: SocketAddr = if peer.is_ipv4() {
            "0.0.0.0:0".parse().expect("address")
        } else {
            "[::]:0".parse().expect("address")
        };
        // Connecting a UDP socket sends nothing; it only picks the route.
        let route = UdpSocket::bind(any)
            .and_then(|probe| probe.connect((peer, 9)).map(|_| probe))
            .and_then(|probe| probe.local_addr())
            .map(|address| address.ip());
        vec![route.unwrap_or(if peer.is_ipv4() {
            IpAddr::from([127, 0, 0, 1])
        } else {
            IpAddr::from(std::net::Ipv6Addr::LOCALHOST)
        })]
    }

    fn publish_counts(&self) {
        let mut counts = self
            .counts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        counts.clear();
        for session in &self.sessions {
            *counts.entry(session.device).or_default() += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        num::NonZero,
    };

    use rodio::{Player, buffer::SamplesBuffer};
    use str0m::{
        change::{SdpAnswer, SdpPendingOffer},
        media::{Direction, MediaKind},
    };

    use super::*;
    use crate::test_support::WAIT;

    const LIMITS: LivenessLimits = LivenessLimits {
        quiet: Duration::from_secs(15),
        silence: Duration::from_secs(30),
        grace: Duration::from_secs(120),
    };

    /// A browser stand-in: a full (not ICE-lite) str0m peer on its own socket.
    struct Browser {
        rtc: Rtc,
        socket: UdpSocket,
        pending: Option<SdpPendingOffer>,
        connected: bool,
        media: usize,
    }

    impl Browser {
        fn new() -> (Self, String) {
            static CRYPTO: Once = Once::new();
            CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut rtc = RtcConfig::new()
                .clear_codecs()
                .enable_opus(true, false)
                .build(Instant::now());
            rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
            let mut change = rtc.sdp_api();
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
            let (offer, pending) = change.apply().unwrap();
            let browser = Self {
                rtc,
                socket,
                pending: Some(pending),
                connected: false,
                media: 0,
            };
            (browser, offer.to_sdp_string())
        }

        fn answered(&mut self, answer: &str) {
            let answer = SdpAnswer::from_sdp_string(answer).unwrap();
            let pending = self.pending.take().unwrap();
            self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
        }

        /// Drive the peer until `done` holds, counting received audio frames.
        fn drive_until(&mut self, done: impl Fn(&Self) -> bool) {
            let local = self.socket.local_addr().unwrap();
            let until = Instant::now() + WAIT;
            let mut buffer = vec![0_u8; 2_048];
            while !done(self) {
                assert!(Instant::now() < until, "the browser never got there");
                loop {
                    match self.rtc.poll_output().unwrap() {
                        Output::Timeout(_) => break,
                        Output::Transmit(transmit) => {
                            let _ = self
                                .socket
                                .send_to(&transmit.contents, transmit.destination);
                        }
                        Output::Event(Event::Connected) => self.connected = true,
                        Output::Event(Event::MediaData(_)) => self.media += 1,
                        Output::Event(_) => {}
                    }
                }
                self.socket
                    .set_read_timeout(Some(Duration::from_millis(5)))
                    .unwrap();
                let input = match self.socket.recv_from(&mut buffer) {
                    Ok((length, source)) => Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local,
                            contents: buffer[..length].try_into().unwrap(),
                        },
                    ),
                    Err(_) => Input::Timeout(Instant::now()),
                };
                self.rtc.handle_input(input).unwrap();
            }
        }
    }

    fn hub(streams: &DeviceStreams) -> WebRtcHub {
        hub_with(streams, LIMITS)
    }

    fn hub_with(streams: &DeviceStreams, liveness: LivenessLimits) -> WebRtcHub {
        WebRtcHub::start(
            WebRtcConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                tcp_bind: "127.0.0.1:0".parse().unwrap(),
                addresses: Vec::new(),
                liveness,
            },
            streams.clone(),
        )
        .unwrap()
    }

    fn tone() -> SamplesBuffer {
        let samples: Vec<f32> = (0..8_000)
            .map(|index| (index as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.5)
            .collect();
        SamplesBuffer::new(NonZero::<u16>::MIN, NonZero::new(16_000).unwrap(), samples)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_browser_plays_a_device_stream_through_the_shared_port() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let (mut browser, offer) = Browser::new();
        let answer = hub
            .offer(5, offer, "127.0.0.1".parse().unwrap())
            .await
            .unwrap()
            .sdp;
        assert!(answer.contains(&format!(" {} typ host", hub.local_addr().port())));
        browser.answered(&answer);
        assert_eq!(hub.sessions(5), 1);
        assert!(streams.is_listening(5), "the session subscribes the device");

        // Once connected, the half-second tone arrives as ~25 frames.
        let mut browser = tokio::task::spawn_blocking(move || {
            browser.drive_until(|browser| browser.connected);
            browser
        })
        .await
        .unwrap();
        let player = Player::connect_new(&streams.mixer(5).unwrap());
        player.append(tone());
        let browser = tokio::task::spawn_blocking(move || {
            browser.drive_until(|browser| browser.media >= 20);
            browser
        })
        .await
        .unwrap();
        assert!(
            browser.media >= 20,
            "{} audio frames received",
            browser.media
        );
    }

    /// A closing page says goodbye: its session ends at once, so the device
    /// shows as offline then, not after the silence and grace periods. The
    /// goodbye can't end another device's session.
    #[tokio::test]
    async fn a_closing_page_ends_its_session_at_once() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let (_browser, offer) = Browser::new();
        let answer = hub
            .offer(7, offer, "127.0.0.1".parse().unwrap())
            .await
            .unwrap();
        assert!(streams.is_connected(7));
        hub.close(8, answer.session);
        hub.close(7, answer.session + 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(hub.sessions(7), 1, "another device's goodbye is ignored");
        hub.close(7, answer.session);
        for _ in 0..100 {
            if hub.sessions(7) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(hub.sessions(7), 0);
        assert!(!streams.is_connected(7));
    }

    /// A page that vanishes without a goodbye (a phone closing a frozen
    /// tab): once nothing has been heard for the quiet limit the device
    /// shows as offline, though its session waits out the grace period.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_gone_quiet_shows_offline_before_its_session_closes() {
        let streams = DeviceStreams::default();
        let hub = hub_with(
            &streams,
            LivenessLimits {
                quiet: Duration::from_millis(500),
                ..LIMITS
            },
        );
        let (mut browser, offer) = Browser::new();
        let answer = hub
            .offer(9, offer, "127.0.0.1".parse().unwrap())
            .await
            .unwrap()
            .sdp;
        browser.answered(&answer);
        let browser = tokio::task::spawn_blocking(move || {
            browser.drive_until(|browser| browser.connected);
            browser
        })
        .await
        .unwrap();
        assert!(streams.is_connected(9));
        drop(browser);
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(!streams.is_connected(9), "quiet: offline");
        assert_eq!(hub.sessions(9), 1, "the session waits out the grace period");
    }

    /// A browser whose network blocks UDP: one active ICE-TCP candidate.
    struct TcpBrowser {
        rtc: Rtc,
        stream: TcpStream,
        local: SocketAddr,
        server: SocketAddr,
        pending: Option<SdpPendingOffer>,
        inbox: Vec<u8>,
        connected: bool,
        media: usize,
    }

    impl TcpBrowser {
        fn new(server: SocketAddr) -> (Self, String) {
            let stream = TcpStream::connect(server).unwrap();
            stream.set_nodelay(true).unwrap();
            let local = stream.local_addr().unwrap();
            let mut rtc = RtcConfig::new()
                .clear_codecs()
                .enable_opus(true, false)
                .build(Instant::now());
            rtc.add_local_candidate(
                Candidate::builder()
                    .tcp()
                    .host(local)
                    .tcptype(TcpType::Active)
                    .build()
                    .unwrap(),
            );
            let mut change = rtc.sdp_api();
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
            let (offer, pending) = change.apply().unwrap();
            let browser = Self {
                rtc,
                stream,
                local,
                server,
                pending: Some(pending),
                inbox: Vec::new(),
                connected: false,
                media: 0,
            };
            (browser, offer.to_sdp_string())
        }

        fn drive_until(&mut self, done: impl Fn(&Self) -> bool) {
            let until = Instant::now() + WAIT;
            let mut buffer = vec![0_u8; 4_096];
            while !done(self) {
                assert!(Instant::now() < until, "the browser never got there");
                loop {
                    match self.rtc.poll_output().unwrap() {
                        Output::Timeout(_) => break,
                        Output::Transmit(transmit) => {
                            assert_eq!(transmit.proto, Protocol::Tcp, "UDP is blocked");
                            let size = u16::try_from(transmit.contents.len()).unwrap();
                            self.stream.write_all(&size.to_be_bytes()).unwrap();
                            self.stream.write_all(&transmit.contents).unwrap();
                        }
                        Output::Event(Event::Connected) => self.connected = true,
                        Output::Event(Event::MediaData(_)) => self.media += 1,
                        Output::Event(_) => {}
                    }
                }
                self.stream
                    .set_read_timeout(Some(Duration::from_millis(5)))
                    .unwrap();
                if let Ok(length) = self.stream.read(&mut buffer) {
                    assert!(length > 0, "the server closed the connection");
                    self.inbox.extend_from_slice(&buffer[..length]);
                }
                let mut handled = false;
                while self.inbox.len() >= 2 {
                    let size = usize::from(u16::from_be_bytes([self.inbox[0], self.inbox[1]]));
                    if self.inbox.len() < 2 + size {
                        break;
                    }
                    let frame: Vec<u8> = self.inbox.drain(..2 + size).skip(2).collect();
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Tcp,
                            source: self.server,
                            destination: self.local,
                            contents: frame.as_slice().try_into().unwrap(),
                        },
                    );
                    self.rtc.handle_input(input).unwrap();
                    handled = true;
                }
                if !handled {
                    self.rtc
                        .handle_input(Input::Timeout(Instant::now()))
                        .unwrap();
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_browser_without_udp_plays_over_ice_tcp() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let (mut browser, offer) = TcpBrowser::new(hub.tcp_local_addr());
        let answer = hub
            .offer(6, offer, "127.0.0.1".parse().unwrap())
            .await
            .unwrap()
            .sdp;
        assert!(
            answer.contains("tcptype passive"),
            "a passive TCP candidate is offered"
        );
        let pending = browser.pending.take().unwrap();
        browser
            .rtc
            .sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap())
            .unwrap();

        // Once connected, the half-second tone arrives as ~25 frames.
        let mut browser = tokio::task::spawn_blocking(move || {
            browser.drive_until(|browser| browser.connected);
            browser
        })
        .await
        .unwrap();
        let player = Player::connect_new(&streams.mixer(6).unwrap());
        player.append(tone());
        let browser = tokio::task::spawn_blocking(move || {
            browser.drive_until(|browser| browser.media >= 20);
            browser
        })
        .await
        .unwrap();
        assert!(
            browser.media >= 20,
            "{} audio frames over TCP",
            browser.media
        );
    }

    #[tokio::test]
    async fn tcp_connections_nobody_claims_or_with_oversized_frames_are_closed() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let mut oversized = TcpStream::connect(hub.tcp_local_addr()).unwrap();
        oversized.write_all(&[0xff, 0xff, 1, 2, 3]).unwrap();
        oversized.set_read_timeout(Some(WAIT)).unwrap();
        let mut buffer = [0_u8; 16];
        assert!(
            matches!(oversized.read(&mut buffer), Ok(0) | Err(_)),
            "closed without a reply"
        );

        // A flood from one address: only the first few are kept open.
        let flood: Vec<TcpStream> = (0..MAXIMUM_UNCLAIMED_PER_ADDRESS + 4)
            .map(|_| TcpStream::connect(hub.tcp_local_addr()).unwrap())
            .collect();
        let open = || {
            flood
                .iter()
                .filter(|stream| {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(50)))
                        .unwrap();
                    let mut byte = [0_u8; 1];
                    // Still open: the read times out rather than ending.
                    matches!((&**stream).read(&mut byte), Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
                })
                .count()
        };
        let until = Instant::now() + WAIT;
        while open() > MAXIMUM_UNCLAIMED_PER_ADDRESS {
            assert!(Instant::now() < until, "the extra connections stay open");
        }
        assert_eq!(open(), MAXIMUM_UNCLAIMED_PER_ADDRESS);
    }

    #[tokio::test]
    async fn unknown_stun_gets_no_answer() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let (_browser, offer) = Browser::new();
        hub.offer(1, offer, "127.0.0.1".parse().unwrap())
            .await
            .unwrap();

        // A STUN binding request with credentials no session has.
        let mut request = vec![0x00, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42];
        request.extend([7_u8; 12]);
        request.extend([0x00, 0x06, 0x00, 0x08]);
        request.extend(b"nobo:dy!");
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        stranger.send_to(&request, hub.local_addr()).unwrap();
        stranger.send_to(b"\x80garbage", hub.local_addr()).unwrap();
        stranger
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut buffer = [0_u8; 512];
        assert!(
            stranger.recv_from(&mut buffer).is_err(),
            "no reply to a stranger"
        );
        assert_eq!(hub.sessions(1), 1, "the real session is untouched");
    }

    #[tokio::test]
    async fn a_device_keeps_at_most_four_sessions_replacing_the_oldest() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        for _ in 0..MAXIMUM_DEVICE_SESSIONS + 2 {
            let (_browser, offer) = Browser::new();
            hub.offer(2, offer, peer).await.unwrap();
        }
        assert_eq!(hub.sessions(2), MAXIMUM_DEVICE_SESSIONS);
        let (_browser, offer) = Browser::new();
        hub.offer(3, offer, peer).await.unwrap();
        assert_eq!(hub.sessions(3), 1, "other devices are separate");
    }

    #[tokio::test]
    async fn offers_other_than_one_receive_only_audio_section_are_refused() {
        let streams = DeviceStreams::default();
        let hub = hub(&streams);
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        let (_browser, good) = Browser::new();
        let refused = |offer: String| async { hub.offer(4, offer, peer).await.unwrap_err() };

        let send_receive = good.replace("a=recvonly", "a=sendrecv");
        assert!(matches!(
            refused(send_receive).await,
            OfferError::Invalid(_)
        ));
        let video = good.replace("m=audio ", "m=video ");
        assert!(matches!(refused(video).await, OfferError::Invalid(_)));
        let two = format!("{good}{}", &good[good.find("m=audio").unwrap()..]);
        assert!(matches!(refused(two).await, OfferError::Invalid(_)));
        let data = format!("{good}m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n");
        assert!(matches!(refused(data).await, OfferError::Invalid(_)));
        let huge = format!("{good}{}", "a=x\r\n".repeat(MAXIMUM_OFFER_BYTES / 5));
        assert!(matches!(refused(huge).await, OfferError::Invalid(_)));
        assert!(matches!(
            refused("m=audio 9\r\na=recvonly\r\n\u{0}\u{ff}".into()).await,
            OfferError::Invalid(_)
        ));
        let no_opus = good.replace("opus/48000", "PCMU/48000");
        assert!(matches!(refused(no_opus).await, OfferError::Invalid(_)));
        assert_eq!(hub.sessions(4), 0);
        hub.offer(4, good, peer).await.unwrap();
        assert_eq!(hub.sessions(4), 1);
    }

    #[test]
    fn a_quiet_session_shows_offline_soon_closes_after_the_grace_period_and_recovers_if_heard() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut liveness = Liveness::new(LIMITS, start);
        // Quiet (offline on Devices) after 15 s, long before it closes.
        assert!(!liveness.quiet(at(15)));
        assert!(liveness.quiet(at(16)));
        assert!(!liveness.expired(at(29)));
        // Quiet from 0 s: trouble from 30 s, closed after 150 s.
        assert!(!liveness.expired(at(149)));
        // A backgrounded tab thaws: recovered.
        liveness.heard(at(149));
        assert!(!liveness.quiet(at(150)));
        assert!(!liveness.expired(at(170)));
        // ICE gives up at 175 s (no check for 15 s); still in grace at 294 s.
        liveness.ice_disconnected(at(175));
        assert!(!liveness.expired(at(294)));
        assert!(liveness.expired(at(296)));

        let mut silent = Liveness::new(LIMITS, start);
        assert!(silent.expired(at(151)));
    }
}
