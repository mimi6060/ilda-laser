//! « Chercher le boîtier » (T-537): find the Art-Net nodes on this Mac's
//! networks, the ShowNET among them, with the public Art-Net 4 ArtPoll.
//!
//! The « ShowNET carte SD » output (T-301) needs the box's address, and
//! whether its firmware takes Art-Net in at all (`2016050502` may not).
//! ArtPoll answers both: every Art-Net node must answer it with an
//! ArtPollReply carrying its IP, its names, its firmware revision and, per
//! port, whether it takes Art-Net in (to DMX or to its own effects) and on
//! which universe. This is the standard Art-Net discovery, from the public
//! specification, in our own code; it is not Laserworld's own discovery
//! (« Search Moncha.NET ») and never touches the ShowNET's encrypted
//! stream.
//!
//! What it sends, and nothing else: **one ArtPoll** (a question, 14 bytes)
//! per broadcast address of this Mac's IPv4 interfaces, then it listens.
//! Never ArtDmx (no light), never ArtAddress or ArtIpProg (they would
//! change a node's settings), never anything while the search isn't asked
//! for: the operator presses « Chercher » (or runs `--find-artnet`). The
//! output itself still sends unicast only, to the address the operator
//! picks (artnet.rs).
//!
//! Tests never leave the loopback: `Mode::Loopback` polls the given
//! addresses only, `Mode::Off` (test studios) sends nothing.

use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HEADER_ID: &[u8; 8] = b"Art-Net\0";
const OP_POLL: u16 = 0x2000;
const OP_POLL_REPLY: u16 = 0x2100;
const PROT_VER: u16 = 14;
/// Bytes of an ArtPoll: ID, OpCode, ProtVer, Flags, DiagPriority.
pub const POLL_LEN: usize = 14;
/// Shortest ArtPollReply we read: up to `NumPorts` and its 4 port types
/// (Art-Net 1 nodes stop at 207 bytes, Art-Net 4 at 239).
pub const MIN_REPLY_LEN: usize = 178;
/// How long a search listens for answers (the spec gives nodes 3 s; real
/// ones answer in well under a second).
pub const LISTEN: Duration = Duration::from_millis(1500);
/// Words in a node's names that point to a Laserworld ShowNET.
const SHOWNET_WORDS: [&str; 4] = ["shownet", "laserworld", "moncha", "showeditor"];

/// One ArtPoll. Flags 0: one reply only, no reply on change, no
/// diagnostics; it changes nothing on any node.
pub fn encode_poll() -> [u8; POLL_LEN] {
    let mut p = [0u8; POLL_LEN];
    p[..8].copy_from_slice(HEADER_ID);
    p[8..10].copy_from_slice(&OP_POLL.to_le_bytes());
    p[10..12].copy_from_slice(&PROT_VER.to_be_bytes());
    p
}

/// One port of a node, from `PortTypes`, `SwOut` and `GoodOutput`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Port {
    /// 1-based, as consoles number them.
    pub number: u8,
    /// Takes Art-Net from the network (PortTypes bit 7): the ShowNET's
    /// « ArtNet input » shows here.
    pub art_net_in: bool,
    /// Sends its input onto the network (bit 6).
    pub art_net_out: bool,
    /// « DMX512 », « MIDI »… (bits 0–5).
    pub protocol: &'static str,
    /// The 15-bit Port-Address it listens to, when `art_net_in`.
    pub universe: Option<u16>,
    /// GoodOutput bit 7: it is receiving Art-Net right now.
    pub receiving: bool,
}

/// One ArtPollReply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Node {
    /// The node's own address (its reply's field, else the sender's).
    pub ip: Ipv4Addr,
    pub short_name: String,
    pub long_name: String,
    /// The node's status text, e.g. `#0001 [0042] Power On Tests successful`.
    pub report: String,
    /// `VersInfo`, the node's firmware revision as it reports it.
    pub firmware: u16,
    /// `Oem` and `EstaMan`: the maker's codes, shown raw.
    pub oem: u16,
    pub esta: u16,
    pub mac: Option<String>,
    /// `BindIndex`: one physical box may answer once per group of 4 ports.
    pub bind_index: u8,
    pub ports: Vec<Port>,
    /// The Mac's interface on the same subnet (`en0`, `en5`…), if any.
    pub via: Option<String>,
    /// One of this Mac's own addresses (MadMapper, a DMX app…).
    pub this_computer: bool,
    /// Its names mention ShowNET, Laserworld or Moncha.
    pub likely_shownet: bool,
    /// What the operator should do, in French.
    pub verdict: String,
}

impl Node {
    /// The first port that takes Art-Net in, and its universe.
    pub fn art_net_input(&self) -> Option<&Port> {
        self.ports.iter().find(|p| p.art_net_in)
    }
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_string()
}

fn protocol(t: u8) -> &'static str {
    match t & 0x3F {
        0 => "DMX512",
        1 => "MIDI",
        2 => "Avab",
        3 => "Colortran CMX",
        4 => "ADB 62.5",
        5 => "Art-Net",
        6 => "DALI",
        _ => "autre",
    }
}

/// Reads an ArtPollReply; `None` for anything else (an ArtPoll, ArtDmx,
/// a short or foreign packet). `from` is the sender.
pub fn decode_reply(p: &[u8], from: Ipv4Addr) -> Option<Node> {
    if p.len() < MIN_REPLY_LEN || &p[..8] != HEADER_ID || u16::from_le_bytes([p[8], p[9]]) != OP_POLL_REPLY {
        return None;
    }
    let field_ip = Ipv4Addr::new(p[10], p[11], p[12], p[13]);
    let ip = if field_ip.is_unspecified() { from } else { field_ip };
    let (net, sub) = (u16::from(p[18] & 0x7F), u16::from(p[19] & 0x0F));
    let num_ports = usize::from(u16::from_be_bytes([p[172], p[173]]).min(4));
    let byte = |i: usize| p.get(i).copied().unwrap_or(0);
    let ports = (0..num_ports)
        .map(|i| {
            let kind = p[174 + i];
            let art_net_in = kind & 0x80 != 0;
            Port {
                number: i as u8 + 1,
                art_net_in,
                art_net_out: kind & 0x40 != 0,
                protocol: protocol(kind),
                universe: art_net_in.then(|| (net << 8) | (sub << 4) | u16::from(byte(190 + i) & 0x0F)),
                receiving: byte(182 + i) & 0x80 != 0,
            }
        })
        .collect();
    let mac = (p.len() >= 207 && p[201..207].iter().any(|&b| b != 0)).then(|| p[201..207].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"));
    let short_name = text(&p[26..44]);
    let long_name = text(&p[44..108]);
    let names = format!("{short_name} {long_name}").to_lowercase();
    let mut node = Node {
        ip,
        likely_shownet: SHOWNET_WORDS.iter().any(|w| names.contains(w)),
        short_name,
        long_name,
        report: text(&p[108..172]),
        firmware: u16::from_be_bytes([p[16], p[17]]),
        oem: u16::from_be_bytes([p[20], p[21]]),
        esta: u16::from_le_bytes([p[24], p[25]]),
        mac,
        bind_index: if p.len() > 211 { p[211] } else { 0 },
        ports,
        via: None,
        this_computer: false,
        verdict: String::new(),
    };
    node.verdict = verdict(&node);
    Some(node)
}

fn verdict(n: &Node) -> String {
    match n.art_net_input() {
        Some(port) => format!(
            "Reçoit l'Art-Net (port {}, univers {}) : la sortie « ShowNET carte SD » peut le piloter. « Utiliser » remplit l'adresse et l'univers.",
            port.number,
            port.universe.unwrap_or(0)
        ),
        None if n.likely_shownet => "Répond, mais n'annonce aucune entrée Art-Net : le mode Art-Net est absent du firmware ou pas activé \
             (Admin Tool : « Data source for internal DMX effects » = ArtNet input, DIP 10 sur ON)."
            .into(),
        None => "Répond à Art-Net mais n'annonce aucune entrée Art-Net (port d'envoi seulement).".into(),
    }
}

/// This Mac's IPv4 interfaces, loopback excluded: name, address, mask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Interface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub broadcast: Ipv4Addr,
}

impl Interface {
    pub fn new(name: &str, ip: Ipv4Addr, netmask: Ipv4Addr) -> Self {
        let broadcast = Ipv4Addr::from(u32::from(ip) | !u32::from(netmask));
        Self { name: name.into(), ip, netmask, broadcast }
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let m = u32::from(self.netmask);
        u32::from(self.ip) & m == u32::from(ip) & m
    }
}

pub fn interfaces() -> Vec<Interface> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some(Interface::new(&i.name, v4.ip, v4.netmask)),
            _ => None,
        })
        .collect()
}

/// Where a search sends its ArtPolls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Each interface's broadcast address, and 255.255.255.255 (a box on
    /// another subnet, e.g. AutoIP 169.254.x.x, still hears it).
    Network,
    /// These addresses only, from an ephemeral port (tests: the loopback).
    Loopback(Vec<SocketAddr>),
    /// Nothing is sent (test studios without a fake node).
    Off,
}

/// A finished search.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub nodes: Vec<Node>,
    pub interfaces: Vec<Interface>,
    /// Addresses the ArtPoll went to.
    pub polled: Vec<String>,
    /// Problems worth showing (port 6454 busy, no interface…), in French.
    pub warnings: Vec<String>,
    /// What to check when nothing useful answered, in French.
    pub hints: Vec<String>,
    pub took_ms: u64,
}

fn listen_socket(port: u16) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // Another Art-Net app on this Mac (our own DMX input, MadMapper) may
    // hold 6454: share it rather than fail.
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let on: libc::c_int = 1;
        // SAFETY: a valid socket and a c_int option value of the right size.
        unsafe {
            libc::setsockopt(sock.as_raw_fd(), libc::SOL_SOCKET, libc::SO_REUSEPORT, (&on as *const libc::c_int).cast(), std::mem::size_of::<libc::c_int>() as libc::socklen_t);
        }
    }
    sock.set_broadcast(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    Ok(sock.into())
}

/// Polls once and listens for `listen`. Blocking: call it off the HTTP
/// worker (`Finder::start`).
pub fn search(mode: &Mode, listen: Duration) -> Report {
    let started = Instant::now();
    let mut report = Report { nodes: vec![], interfaces: vec![], polled: vec![], warnings: vec![], hints: vec![], took_ms: 0 };
    let (sock, targets) = match mode {
        Mode::Off => {
            report.warnings.push("Recherche désactivée dans ce studio de test.".into());
            return report;
        }
        Mode::Loopback(targets) => match UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) {
            Ok(s) => (s, targets.clone()),
            Err(e) => {
                report.warnings.push(format!("Impossible d'ouvrir un port UDP : {e}"));
                return report;
            }
        },
        Mode::Network => {
            report.interfaces = interfaces();
            if report.interfaces.is_empty() {
                report.warnings.push("Ce Mac n'a aucune adresse IPv4 : câble débranché, ou interface Ethernet désactivée.".into());
            }
            // Nodes answer to port 6454 of the asker: listen there if we can.
            let sock = match listen_socket(crate::artnet::PORT) {
                Ok(s) => s,
                Err(e) => {
                    report.warnings.push(format!(
                        "Le port Art-Net 6454 est déjà pris sur ce Mac ({e}) : seuls les boîtiers qui répondent à l'expéditeur seront vus. Fermez MadMapper ou l'autre logiciel Art-Net et relancez."
                    ));
                    match listen_socket(0) {
                        Ok(s) => s,
                        Err(e) => {
                            report.warnings.push(format!("Impossible d'ouvrir un port UDP : {e}"));
                            return report;
                        }
                    }
                }
            };
            let mut targets: Vec<SocketAddr> = report.interfaces.iter().map(|i| SocketAddr::from((i.broadcast, crate::artnet::PORT))).collect();
            targets.push(SocketAddr::from((Ipv4Addr::BROADCAST, crate::artnet::PORT)));
            targets.dedup();
            (sock, targets)
        }
    };
    let poll = encode_poll();
    for t in &targets {
        match sock.send_to(&poll, t) {
            Ok(_) => report.polled.push(t.to_string()),
            Err(e) => report.warnings.push(format!("ArtPoll vers {t} impossible : {e}")),
        }
    }
    let own: Vec<Ipv4Addr> = report.interfaces.iter().map(|i| i.ip).collect();
    let deadline = started + listen;
    let mut buf = [0u8; 1024];
    while let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        if sock.set_read_timeout(Some(left)).is_err() {
            break;
        }
        let (len, from) = match sock.recv_from(&mut buf) {
            Ok(r) => r,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => break,
            Err(_) => continue,
        };
        let IpAddr::V4(from) = from.ip() else { continue };
        let Some(mut node) = decode_reply(&buf[..len], from) else { continue };
        if report.nodes.iter().any(|n| n.ip == node.ip && n.bind_index == node.bind_index) {
            continue;
        }
        node.this_computer = own.contains(&node.ip) || node.ip.is_loopback() && matches!(mode, Mode::Network);
        node.via = report.interfaces.iter().find(|i| i.contains(node.ip)).map(|i| i.name.clone());
        report.nodes.push(node);
    }
    // The likely box first, then the ones that take Art-Net in.
    report.nodes.sort_by_key(|n| (n.this_computer, !n.likely_shownet, n.art_net_input().is_none(), n.ip));
    report.hints = hints(&report, mode);
    report.took_ms = started.elapsed().as_millis() as u64;
    report
}

fn hints(r: &Report, mode: &Mode) -> Vec<String> {
    let mut h = vec![];
    let boxes: Vec<&Node> = r.nodes.iter().filter(|n| !n.this_computer).collect();
    if boxes.iter().any(|n| n.art_net_input().is_some()) {
        return h;
    }
    if boxes.is_empty() {
        h.push("Aucun boîtier n'a répondu. Vérifiez qu'il est allumé et relié en Ethernet au même switch que ce Mac (pas en Wi-Fi).".into());
        h.push("Fermez MadMapper, Showcontroller et Showeditor : en mode streaming, le ShowNET n'écoute pas l'Art-Net.".into());
        h.push("Le firmware 2016050502 n'a peut-être pas le mode Art-Net : il se met à jour avec l'Admin Tool de Laserworld (Windows), puis « Data source for internal DMX effects » = ArtNet input et DIP 10 sur ON, boîtier éteint.".into());
        if matches!(mode, Mode::Network) && r.interfaces.len() == 1 && r.interfaces[0].name.starts_with("en0") {
            h.push("Seule l'interface en0 a une adresse : si le boîtier est sur un adaptateur USB-Ethernet, vérifiez qu'il a bien une IP (DHCP ou manuelle).".into());
        }
    } else {
        h.push("Des boîtiers répondent, mais aucun n'annonce d'entrée Art-Net : le ShowNET n'est pas en mode Art-Net (Admin Tool, DIP 10).".into());
    }
    if boxes.iter().any(|n| n.via.is_none()) {
        h.push("Un boîtier a répondu depuis un autre sous-réseau que ce Mac : donnez-leur des adresses du même réseau (ex. 192.168.1.x / 255.255.255.0), sinon l'envoi direct n'arrivera pas.".into());
    }
    h
}

#[derive(Default)]
struct State {
    searching: bool,
    last: Option<Report>,
}

/// The search behind RÉGLAGES › Sorties › « Chercher » : one at a time,
/// on its own thread; `view` gives the state and the last report.
pub struct Finder {
    mode: Mode,
    state: Arc<Mutex<State>>,
}

impl Finder {
    pub fn new(mode: Mode) -> Self {
        Self { mode, state: Arc::default() }
    }

    /// Starts a search unless one runs. Returns at once.
    pub fn start(&self) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.searching {
                return;
            }
            s.searching = true;
        }
        let (mode, state) = (self.mode.clone(), Arc::clone(&self.state));
        let spawned = std::thread::Builder::new().name("artpoll".into()).spawn(move || {
            let report = search(&mode, LISTEN);
            log::info!("Recherche Art-Net : {} réponse(s) en {} ms", report.nodes.len(), report.took_ms);
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.last = Some(report);
            s.searching = false;
        });
        if spawned.is_err() {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).searching = false;
        }
    }

    pub fn view(&self) -> serde_json::Value {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({ "searching": s.searching, "report": s.last })
    }
}

/// The `--find-artnet` table.
pub fn print_report(r: &Report) -> String {
    let mut out = String::new();
    for i in &r.interfaces {
        out += &format!("Interface {} : {} / {}\n", i.name, i.ip, i.netmask);
    }
    for w in &r.warnings {
        out += &format!("! {w}\n");
    }
    if r.nodes.is_empty() {
        out += "Aucun nœud Art-Net n'a répondu.\n";
    }
    for n in &r.nodes {
        let name = if n.long_name.is_empty() { &n.short_name } else { &n.long_name };
        out += &format!(
            "{}{}  « {} »  firmware {:#06x}{}{}\n    {}\n",
            n.ip,
            n.via.as_ref().map(|v| format!(" (via {v})")).unwrap_or_default(),
            name,
            n.firmware,
            if n.this_computer { "  [ce Mac]" } else { "" },
            if n.likely_shownet { "  [ShowNET probable]" } else { "" },
            n.verdict
        );
        if !n.report.is_empty() {
            out += &format!("    État : {}\n", n.report);
        }
    }
    for h in &r.hints {
        out += &format!("→ {h}\n");
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An ArtPollReply as a node would send it: `ports` are PortTypes,
    /// one universe nibble each.
    pub fn reply(ip: Ipv4Addr, short: &str, long: &str, ports: &[u8], net: u8, sub: u8, sw_out: [u8; 4]) -> Vec<u8> {
        let mut p = vec![0u8; 239];
        p[..8].copy_from_slice(HEADER_ID);
        p[8..10].copy_from_slice(&OP_POLL_REPLY.to_le_bytes());
        p[10..14].copy_from_slice(&ip.octets());
        p[14..16].copy_from_slice(&6454u16.to_le_bytes());
        p[16..18].copy_from_slice(&0x0102u16.to_be_bytes());
        p[18] = net;
        p[19] = sub;
        p[26..26 + short.len()].copy_from_slice(short.as_bytes());
        p[44..44 + long.len()].copy_from_slice(long.as_bytes());
        p[108..116].copy_from_slice(b"#0001 OK");
        p[172..174].copy_from_slice(&(ports.len() as u16).to_be_bytes());
        p[174..174 + ports.len()].copy_from_slice(ports);
        p[190..194].copy_from_slice(&sw_out);
        p[201..207].copy_from_slice(&[0x00, 0x1b, 0x2c, 0x3d, 0x4e, 0x5f]);
        p
    }

    /// A fake node on the loopback: answers each ArtPoll with `answer`,
    /// counts every packet it got, and records anything that isn't one.
    pub fn fake_node(answer: Vec<u8>) -> (SocketAddr, Arc<Mutex<Vec<Vec<u8>>>>) {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = sock.local_addr().unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&got);
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            while let Ok((len, from)) = sock.recv_from(&mut buf) {
                seen.lock().unwrap().push(buf[..len].to_vec());
                if buf[..len] == encode_poll() {
                    sock.send_to(&answer, from).unwrap();
                }
            }
        });
        (addr, got)
    }

    #[test]
    fn an_artpoll_is_a_question_and_nothing_else() {
        let p = encode_poll();
        assert_eq!(&p[..8], b"Art-Net\0");
        assert_eq!(u16::from_le_bytes([p[8], p[9]]), 0x2000, "OpPoll, never OpDmx / OpAddress / OpIpProg");
        assert_eq!(u16::from_be_bytes([p[10], p[11]]), 14);
        assert_eq!(&p[12..], &[0, 0], "no reply-on-change, no diagnostics");
    }

    #[test]
    fn a_shownet_reply_with_artnet_in_gives_its_universe() {
        let ip = Ipv4Addr::new(192, 168, 1, 60);
        let n = decode_reply(&reply(ip, "ShowNET", "Laserworld ShowNET", &[0x80], 0, 1, [2, 0, 0, 0]), Ipv4Addr::new(10, 0, 0, 1)).unwrap();
        assert_eq!(n.ip, ip, "the reply's own IP wins over the sender's");
        assert!(n.likely_shownet);
        assert_eq!(n.firmware, 0x0102);
        assert_eq!(n.mac.as_deref(), Some("00:1b:2c:3d:4e:5f"));
        assert_eq!(n.report, "#0001 OK");
        let port = n.art_net_input().unwrap();
        assert_eq!((port.number, port.protocol, port.universe), (1, "DMX512", Some(0x12)));
        assert!(n.verdict.contains("univers 18"), "{}", n.verdict);
    }

    #[test]
    fn a_shownet_without_artnet_in_says_why() {
        let n = decode_reply(&reply(Ipv4Addr::UNSPECIFIED, "Moncha", "", &[0x40], 0, 0, [0; 4]), Ipv4Addr::new(169, 254, 3, 4)).unwrap();
        assert_eq!(n.ip, Ipv4Addr::new(169, 254, 3, 4), "an empty IP field: the sender's");
        assert!(n.art_net_input().is_none());
        assert!(n.verdict.contains("Admin Tool"), "{}", n.verdict);
    }

    #[test]
    fn anything_but_a_reply_is_ignored() {
        let from = Ipv4Addr::LOCALHOST;
        assert!(decode_reply(&encode_poll(), from).is_none());
        let mut dmx = reply(from, "x", "", &[0x80], 0, 0, [0; 4]);
        dmx[8..10].copy_from_slice(&0x5000u16.to_le_bytes());
        assert!(decode_reply(&dmx, from).is_none());
        assert!(decode_reply(&reply(from, "x", "", &[0x80], 0, 0, [0; 4])[..MIN_REPLY_LEN - 1], from).is_none());
        let mut many = reply(from, "x", "", &[0x80], 0, 0, [0; 4]);
        many[172..174].copy_from_slice(&200u16.to_be_bytes());
        assert_eq!(decode_reply(&many, from).unwrap().ports.len(), 4, "NumPorts is capped at 4");
    }

    #[test]
    fn subnets_and_broadcasts() {
        let i = Interface::new("en5", Ipv4Addr::new(192, 168, 129, 10), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(i.broadcast, Ipv4Addr::new(192, 168, 129, 255));
        assert!(i.contains(Ipv4Addr::new(192, 168, 129, 51)));
        assert!(!i.contains(Ipv4Addr::new(169, 254, 3, 4)));
        let auto = Interface::new("en6", Ipv4Addr::new(169, 254, 7, 8), Ipv4Addr::new(255, 255, 0, 0));
        assert_eq!(auto.broadcast, Ipv4Addr::new(169, 254, 255, 255));
    }

    #[test]
    fn a_loopback_search_finds_the_fake_box_and_sends_only_artpolls() {
        let (node, got) = fake_node(reply(Ipv4Addr::new(192, 168, 1, 60), "ShowNET", "Laserworld ShowNET", &[0x80], 0, 0, [0; 4]));
        let r = search(&Mode::Loopback(vec![node]), Duration::from_millis(800));
        assert_eq!(r.nodes.len(), 1, "{r:?}");
        assert!(r.nodes[0].likely_shownet && r.nodes[0].art_net_input().is_some());
        assert!(r.hints.is_empty(), "a usable box: no hints {:?}", r.hints);
        let got = got.lock().unwrap();
        assert!(!got.is_empty() && got.iter().all(|p| p[..] == encode_poll()), "only ArtPolls ever reach a node");
    }

    #[test]
    fn nobody_answering_gives_the_checks_to_make() {
        let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let r = search(&Mode::Loopback(vec![silent.local_addr().unwrap()]), Duration::from_millis(200));
        assert!(r.nodes.is_empty());
        assert!(r.hints.iter().any(|h| h.contains("MadMapper")) && r.hints.iter().any(|h| h.contains("2016050502")), "{:?}", r.hints);
    }

    #[test]
    fn off_sends_nothing() {
        let (node, got) = fake_node(vec![]);
        let r = search(&Mode::Off, Duration::from_millis(100));
        assert!(r.nodes.is_empty() && r.polled.is_empty());
        std::thread::sleep(Duration::from_millis(100));
        assert!(got.lock().unwrap().is_empty(), "nothing reached {node}");
    }

    #[test]
    fn the_finder_runs_one_search_at_a_time_in_the_background() {
        let (node, _) = fake_node(reply(Ipv4Addr::new(10, 1, 1, 9), "Node", "", &[0x80], 0, 0, [3, 0, 0, 0]));
        let f = Finder::new(Mode::Loopback(vec![node]));
        f.start();
        f.start();
        assert_eq!(f.view()["searching"], true);
        let t0 = Instant::now();
        while f.view()["searching"] == true && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let v = f.view();
        assert_eq!(v["report"]["nodes"][0]["ip"], "10.1.1.9");
        assert_eq!(v["report"]["nodes"][0]["ports"][0]["universe"], 3);
    }
}
