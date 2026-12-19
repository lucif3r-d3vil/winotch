//! Phone link transport: the KDE Connect LAN protocol, so the free KDE Connect app on Android
//! (or iOS / Linux) can pair with Winotch.
//!
//! Discovery is a UDP identity broadcast on port 1716. The side that opens the TCP connection sends
//! its identity in plain text and then acts as the TLS *server*; the other side is the TLS client.
//! Both present self-signed certificates (CN = device id); a device's certificate is pinned when
//! it is paired. Unpaired devices may only exchange pairing packets.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, ClientConnection, Connection, DigitallySignedStruct, DistinguishedName, ServerConfig, ServerConnection, SignatureScheme};
use serde_json::{json, Value};

use crate::state::{self, Pairing, Phone};
use crate::{phone, util};

pub const UDP_PORT: u16 = 1716;
const PAYLOAD_PORTS: std::ops::RangeInclusive<u16> = 1739..=1764;
const PROTOCOL: u64 = 8;
/// Longest packet accepted (a phone's notification with a long conversation is far below this).
const MAX_PACKET: usize = 1024 * 1024;
/// Open connections at once, and how many of them may be unpaired.
const MAX_LINKS: usize = 16;
const MAX_UNPAIRED: usize = 4;
static ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Only talk to devices on local networks: private ranges, link-local, loopback and
/// Tailscale's 100.64.0.0/10. Anything else (a spoofed UDP source, say) is ignored.
fn local_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || (v.octets()[0] == 100 && (v.octets()[1] & 0xC0) == 64),
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Counts a connection while it is alive.
struct Slot;
impl Slot {
    fn take() -> Option<Slot> {
        let n = ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n >= MAX_LINKS { ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); return None; }
        Some(Slot)
    }
}
impl Drop for Slot { fn drop(&mut self) { ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); } }

const INCOMING: [&str; 13] = ["kdeconnect.ping", "kdeconnect.battery", "kdeconnect.clipboard", "kdeconnect.clipboard.connect",
    "kdeconnect.share.request", "kdeconnect.notification", "kdeconnect.mpris", "kdeconnect.mpris.request", "kdeconnect.findmyphone.request",
    "kdeconnect.telephony", "kdeconnect.sms.messages", "kdeconnect.contacts.response_uids_timestamps", "kdeconnect.contacts.response_vcards"];
const OUTGOING: [&str; 17] = ["kdeconnect.ping", "kdeconnect.battery.request", "kdeconnect.clipboard", "kdeconnect.clipboard.connect",
    "kdeconnect.share.request", "kdeconnect.notification.request", "kdeconnect.notification.reply", "kdeconnect.notification.action",
    "kdeconnect.mpris", "kdeconnect.mpris.request", "kdeconnect.findmyphone.request",
    "kdeconnect.telephony.request_mute", "kdeconnect.sms.request", "kdeconnect.sms.request_conversations", "kdeconnect.sms.request_conversation",
    "kdeconnect.contacts.request_all_uids_timestamps", "kdeconnect.contacts.request_vcards_by_uid"];

// ----------------------------------------------------------------- our identity

struct Me { id: String, name: String, cert: Vec<u8>, key: Vec<u8> }

static ME: LazyLock<Me> = LazyLock::new(load_identity);

fn dir() -> PathBuf { util::data_dir().join("phone") }

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn load_identity() -> Me {
    let d = dir();
    let _ = std::fs::create_dir_all(&d);
    let id = std::fs::read_to_string(d.join("device_id")).ok().map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or_else(|| { let id = random_hex(16); let _ = std::fs::write(d.join("device_id"), &id); id });
    let (cert, key) = match (std::fs::read(d.join("cert.der")), std::fs::read(d.join("key.der"))) {
        (Ok(c), Ok(k)) => (c, k),
        _ => {
            let (c, k) = make_cert(&id);
            let _ = std::fs::write(d.join("cert.der"), &c);
            let _ = std::fs::write(d.join("key.der"), &k);
            (c, k)
        }
    };
    let raw = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
    let mut name: String = raw.chars().filter(|c| !"\"',;:.!?()[]<>".contains(*c)).take(32).collect();
    if name.trim().is_empty() { name = "Windows PC".into(); }
    Me { id, name, cert, key }
}

fn make_cert(id: &str) -> (Vec<u8>, Vec<u8>) {
    let kp = rcgen::KeyPair::generate().expect("key");
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, id);
    dn.push(rcgen::DnType::OrganizationName, "KDE");
    dn.push(rcgen::DnType::OrganizationalUnitName, "Kde connect");
    params.distinguished_name = dn;
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2035, 1, 1);
    params.serial_number = Some(rcgen::SerialNumber::from(vec![10u8]));
    let cert = params.self_signed(&kp).expect("certificate");
    (cert.der().to_vec(), kp.serialize_der())
}

pub fn my_name() -> String { ME.name.clone() }

pub fn packet(ty: &str, body: Value) -> Value {
    json!({ "id": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0), "type": ty, "body": body })
}

fn identity(tcp_port: Option<u16>, target: Option<&str>) -> Value {
    let mut b = json!({
        "deviceId": ME.id, "deviceName": ME.name, "deviceType": "desktop", "protocolVersion": PROTOCOL,
        "incomingCapabilities": INCOMING, "outgoingCapabilities": OUTGOING,
    });
    if let Some(p) = tcp_port { b["tcpPort"] = json!(p); }
    if let Some(t) = target { b["targetDeviceId"] = json!(t); b["targetProtocolVersion"] = json!(PROTOCOL); }
    packet("kdeconnect.identity", b)
}

// ----------------------------------------------------------------- trusted devices

#[derive(Clone)]
struct Trusted { name: String, cert: Vec<u8>, tablet: bool, ip: Option<IpAddr> }

static TRUSTED: LazyLock<Mutex<HashMap<String, Trusted>>> = LazyLock::new(|| Mutex::new(load_trusted()));

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn unhex(s: &str) -> Vec<u8> { (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect() }

fn load_trusted() -> HashMap<String, Trusted> {
    let v: Value = std::fs::read_to_string(dir().join("trusted.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
    let mut m = HashMap::new();
    if let Some(o) = v.as_object() {
        for (id, d) in o {
            let s = |k: &str| d.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            m.insert(id.clone(), Trusted { name: s("name"), cert: unhex(&s("cert")), tablet: d.get("tablet").and_then(|x| x.as_bool()).unwrap_or(false), ip: s("ip").parse().ok() });
        }
    }
    m
}

fn save_trusted(m: &HashMap<String, Trusted>) {
    let o: serde_json::Map<String, Value> = m.iter().map(|(id, t)| (id.clone(), json!({
        "name": t.name, "cert": hex(&t.cert), "tablet": t.tablet, "ip": t.ip.map(|i| i.to_string()).unwrap_or_default(),
    }))).collect();
    let _ = std::fs::write(dir().join("trusted.json"), serde_json::to_string_pretty(&Value::Object(o)).unwrap_or_default());
}

pub fn is_trusted(id: &str) -> bool { TRUSTED.lock().unwrap().contains_key(id) }

// ----------------------------------------------------------------- TLS

#[derive(Debug)]
struct AnyServer(Arc<CryptoProvider>);
impl ServerCertVerifier for AnyServer {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion()) // pinned after the handshake (see `run_link`)
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
}

#[derive(Debug)]
struct AnyClient(Arc<CryptoProvider>);
impl ClientCertVerifier for AnyClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] { &[] }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
    fn client_auth_mandatory(&self) -> bool { true }
}

fn provider() -> Arc<CryptoProvider> { Arc::new(rustls::crypto::ring::default_provider()) }
fn my_chain() -> Vec<CertificateDer<'static>> { vec![CertificateDer::from(ME.cert.clone())] }
fn my_key() -> PrivateKeyDer<'static> { PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ME.key.clone())) }

static CLIENT_CFG: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let p = provider();
    let mut c = ClientConfig::builder_with_provider(p.clone()).with_safe_default_protocol_versions().expect("tls versions")
        .dangerous().with_custom_certificate_verifier(Arc::new(AnyServer(p)))
        .with_client_auth_cert(my_chain(), my_key()).expect("client cert");
    c.enable_sni = false;
    Arc::new(c)
});

static SERVER_CFG: LazyLock<Arc<ServerConfig>> = LazyLock::new(|| {
    let p = provider();
    Arc::new(ServerConfig::builder_with_provider(p.clone()).with_safe_default_protocol_versions().expect("tls versions")
        .with_client_cert_verifier(Arc::new(AnyClient(p)))
        .with_single_cert(my_chain(), my_key()).expect("server cert"))
});

fn tls_client(sock: TcpStream) -> io::Result<Tls> {
    let conn = ClientConnection::new(CLIENT_CFG.clone(), ServerName::try_from("kdeconnect").expect("name")).map_err(io::Error::other)?;
    Tls::new(Connection::Client(conn), sock)
}

fn tls_server(sock: TcpStream) -> io::Result<Tls> {
    let conn = ServerConnection::new(SERVER_CFG.clone()).map_err(io::Error::other)?;
    Tls::new(Connection::Server(conn), sock)
}

struct Tls { conn: Connection, sock: TcpStream, buf: Vec<u8>, raw: bool }

impl Tls {
    fn new(conn: Connection, sock: TcpStream) -> io::Result<Tls> {
        let mut t = Tls { conn, sock, buf: Vec::new(), raw: false };
        t.sock.set_read_timeout(Some(Duration::from_secs(10)))?;
        while t.conn.is_handshaking() { t.conn.complete_io(&mut t.sock)?; }
        Ok(t)
    }

    fn peer_cert(&self) -> Vec<u8> { self.conn.peer_certificates().and_then(|c| c.first()).map(|c| c.to_vec()).unwrap_or_default() }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.conn.writer().write_all(data)?;
        while self.conn.wants_write() { self.conn.write_tls(&mut self.sock)?; }
        Ok(())
    }

    fn send_packet(&mut self, v: &Value) -> io::Result<()> { self.send(format!("{v}\n").as_bytes()) }

    /// Read what arrives within the socket timeout. Ok(false) once the peer has closed.
    fn pump(&mut self) -> io::Result<bool> {
        match self.conn.read_tls(&mut self.sock) {
            Ok(0) => return Ok(false),
            Ok(_) => { self.conn.process_new_packets().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?; }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
        let mut tmp = [0u8; 16384];
        loop {
            match self.conn.reader().read(&mut tmp) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    if !self.raw && self.buf.len() > MAX_PACKET && !self.buf.contains(&b'\n') {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "packet too large"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        while self.conn.wants_write() { self.conn.write_tls(&mut self.sock)?; }
        Ok(true)
    }

    fn next_line(&mut self) -> Option<String> {
        let i = self.buf.iter().position(|&b| b == b'\n')?;
        let line: Vec<u8> = self.buf.drain(..=i).collect();
        Some(String::from_utf8_lossy(&line).trim().to_string())
    }

    /// Wait for the next packet (up to `wait`).
    fn read_packet(&mut self, wait: Duration) -> io::Result<Value> {
        let start = Instant::now();
        loop {
            if let Some(l) = self.next_line() {
                if l.is_empty() { continue; }
                return serde_json::from_str(&l).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
            }
            if start.elapsed() > wait { return Err(io::Error::new(io::ErrorKind::TimedOut, "no packet")); }
            if !self.pump()? { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed")); }
        }
    }
}

/// SHA-256 based code both devices show while pairing (protocol v8: both public keys, larger first, then the timestamp).
fn verification_code(peer_cert: &[u8], timestamp: u64) -> String {
    use sha2::{Digest, Sha256};
    let spki = |der: &[u8]| x509_parser::parse_x509_certificate(der).map(|(_, c)| c.tbs_certificate.subject_pki.raw.to_vec()).unwrap_or_default();
    let (a, b) = (spki(peer_cert), spki(&ME.cert));
    let (x, y) = if a < b { (b, a) } else { (a, b) };
    let mut h = Sha256::new();
    h.update(&x);
    h.update(&y);
    h.update(timestamp.to_string().as_bytes());
    hex(&h.finalize())[..8].to_uppercase()
}

// ----------------------------------------------------------------- links

enum Out { Packet(Value), Close }

struct Link { tx: Sender<Out>, ip: IpAddr, cert: Vec<u8>, name: String, tablet: bool }

static LINKS: LazyLock<Mutex<HashMap<String, Link>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static CONNECTING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
/// pairing in progress: device -> (we asked?, timestamp, started)
static PAIRING: LazyLock<Mutex<HashMap<String, (bool, u64, Instant)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// devices that asked to pair recently (spam guard)
static RECENT_PAIR: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// last outgoing connection attempt per device (UDP announcements can't make us hammer anyone)
static LAST_DIAL: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn send(device: &str, p: Value) -> bool {
    LINKS.lock().unwrap().get(device).map(|l| l.tx.send(Out::Packet(p)).is_ok()).unwrap_or(false)
}

/// Send to every connected, paired device.
pub fn broadcast(p: Value) {
    let ids: Vec<String> = LINKS.lock().unwrap().keys().filter(|id| is_trusted(id)).cloned().collect();
    for id in ids { send(&id, p.clone()); }
}

pub fn peer_ip(device: &str) -> Option<IpAddr> { LINKS.lock().unwrap().get(device).map(|l| l.ip) }
fn peer_cert(device: &str) -> Option<Vec<u8>> { LINKS.lock().unwrap().get(device).map(|l| l.cert.clone()) }

/// Rebuild the device list shown in the notch.
fn publish() {
    let links = LINKS.lock().unwrap();
    let trusted = TRUSTED.lock().unwrap();
    let pairing = PAIRING.lock().unwrap();
    let mut out: Vec<Phone> = Vec::new();
    let old = state::with(|st| st.phones.clone());
    let battery = |id: &str| old.iter().find(|p| p.id == id).and_then(|p| p.battery);
    for (id, t) in trusted.iter() {
        out.push(Phone { id: id.clone(), name: t.name.clone(), tablet: t.tablet, paired: true, connected: links.contains_key(id), battery: battery(id), pairing: Pairing::None });
    }
    for (id, l) in links.iter() {
        if trusted.contains_key(id) { continue; }
        let p = match pairing.get(id) {
            Some((true, _, _)) => Pairing::Requested,
            Some((false, ts, _)) => Pairing::Incoming(verification_code(&l.cert, *ts)),
            None => Pairing::None,
        };
        out.push(Phone { id: id.clone(), name: l.name.clone(), tablet: l.tablet, paired: false, connected: true, battery: None, pairing: p });
    }
    out.sort_by(|a, b| b.paired.cmp(&a.paired).then(b.connected.cmp(&a.connected)).then(a.name.cmp(&b.name)));
    drop((links, trusted, pairing));
    state::with(|st| st.phones = out);
    util::wake();
}

/// The phone connected to us: it sent its identity in the clear, we are the TLS client.
fn incoming(mut sock: TcpStream) {
    let Ok(addr) = sock.peer_addr() else { return };
    if !local_peer(addr.ip()) { return; }
    let Some(_slot) = Slot::take() else { return };
    let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
    let Some(line) = read_plain_line(&mut sock) else { return };
    let Ok(id) = serde_json::from_str::<Value>(&line) else { return };
    let Some(dev) = id["body"]["deviceId"].as_str().map(String::from) else { return };
    if dev == ME.id || LINKS.lock().unwrap().contains_key(&dev) { return; }
    match tls_client(sock) {
        Ok(tls) => run_link(dev, addr.ip(), tls),
        Err(e) => util::log(&format!("phone: TLS (client) with {addr} failed: {e}")),
    }
}

/// We found the phone (UDP): connect, send our identity, then act as TLS server.
fn outgoing(addr: SocketAddr, dev: String) {
    let Some(_slot) = Slot::take() else { CONNECTING.lock().unwrap().remove(&dev); return };
    let res = (|| -> io::Result<Tls> {
        let mut sock = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        sock.write_all(format!("{}\n", identity(None, Some(&dev))).as_bytes())?;
        tls_server(sock)
    })();
    CONNECTING.lock().unwrap().remove(&dev);
    match res {
        Ok(tls) => run_link(dev, addr.ip(), tls),
        Err(e) => util::log(&format!("phone: connect to {addr} failed: {e}")),
    }
}

fn read_plain_line(sock: &mut TcpStream) -> Option<String> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while out.len() < 64 * 1024 {
        match sock.read(&mut b) { Ok(1) => { if b[0] == b'\n' { break; } out.push(b[0]); } _ => return None }
    }
    Some(String::from_utf8_lossy(&out).to_string())
}

fn run_link(dev: String, ip: IpAddr, mut tls: Tls) {
    // both sides send their full identity over TLS
    if tls.send_packet(&identity(None, None)).is_err() { return; }
    let Ok(idp) = tls.read_packet(Duration::from_secs(10)) else { util::log("phone: no identity after TLS"); return };
    let body = &idp["body"];
    if idp["type"] != "kdeconnect.identity" || body["deviceId"].as_str() != Some(dev.as_str()) { util::log("phone: identity mismatch"); return; }
    let name: String = body["deviceName"].as_str().unwrap_or("Phone").chars().filter(|c| !"\"',;:.!?()[]<>".contains(*c)).take(32).collect();
    let tablet = body["deviceType"].as_str() == Some("tablet");
    let cert = tls.peer_cert();
    // a paired device must present the certificate it paired with
    if let Some(t) = TRUSTED.lock().unwrap().get_mut(&dev) {
        if t.cert != cert { util::log(&format!("phone: {name} presented a different certificate; ignoring it")); return; }
        t.ip = Some(ip);
        t.name = name.clone();
    }
    let (tx, rx) = channel();
    {
        let mut links = LINKS.lock().unwrap();
        if links.contains_key(&dev) { return; } // raced with a second connection
        let unpaired = links.keys().filter(|k| !is_trusted(k)).count();
        if !is_trusted(&dev) && unpaired >= MAX_UNPAIRED { return; }
        links.insert(dev.clone(), Link { tx, ip, cert, name: name.clone(), tablet });
    }
    util::log(&format!("phone: connected to {name} ({ip})"));
    publish();
    if is_trusted(&dev) { save_trusted(&TRUSTED.lock().unwrap()); phone::on_connect(&dev); }

    let _ = tls.sock.set_read_timeout(Some(Duration::from_millis(120)));
    'link: loop {
        while let Ok(o) = rx.try_recv() {
            match o {
                Out::Packet(p) => { if tls.send_packet(&p).is_err() { break 'link; } }
                Out::Close => break 'link,
            }
        }
        match tls.pump() { Ok(true) => {}, _ => break }
        while let Some(line) = tls.next_line() {
            if line.is_empty() { continue; }
            let Ok(p) = serde_json::from_str::<Value>(&line) else { continue };
            handle(&dev, &p);
        }
        // a pairing request we sent expires after 30 s
        let expired = PAIRING.lock().unwrap().get(&dev).map(|(_, _, t)| t.elapsed() > Duration::from_secs(30)).unwrap_or(false);
        if expired { PAIRING.lock().unwrap().remove(&dev); publish(); }
    }
    LINKS.lock().unwrap().remove(&dev);
    PAIRING.lock().unwrap().remove(&dev);
    util::log(&format!("phone: {name} disconnected"));
    phone::on_disconnect(&dev);
    publish();
}

fn handle(dev: &str, p: &Value) {
    let ty = p["type"].as_str().unwrap_or("");
    if ty == "kdeconnect.pair" { on_pair(dev, &p["body"]); return; }
    if !is_trusted(dev) { return; } // unpaired devices may only pair
    phone::on_packet(dev, p);
}

fn on_pair(dev: &str, body: &Value) {
    let want = body["pair"].as_bool().unwrap_or(false);
    let ours = PAIRING.lock().unwrap().get(dev).map(|x| x.0).unwrap_or(false);
    if !want {
        PAIRING.lock().unwrap().remove(dev);
        if TRUSTED.lock().unwrap().remove(dev).is_some() { save_trusted(&TRUSTED.lock().unwrap()); util::log("phone: unpaired by the phone"); }
        publish();
        return;
    }
    if ours {
        // the phone accepted our request
        trust(dev);
        return;
    }
    let cert = peer_cert(dev).unwrap_or_default();
    if TRUSTED.lock().unwrap().get(dev).map(|t| t.cert == cert).unwrap_or(false) {
        send(dev, packet("kdeconnect.pair", json!({ "pair": true }))); // already paired with this phone
        return;
    }
    let ts = body["timestamp"].as_u64().unwrap_or_else(util::unix_now);
    if ts.abs_diff(util::unix_now()) > 30 * 60 { util::log("phone: pairing request with a stale timestamp"); return; }
    // one request on screen at a time, and a rejected device waits a minute before asking again
    {
        let mut recent = RECENT_PAIR.lock().unwrap();
        recent.retain(|_, t| t.elapsed() < Duration::from_secs(60));
        if recent.contains_key(dev) { return; }
        if PAIRING.lock().unwrap().values().any(|(ours, _, t)| !*ours && t.elapsed() < Duration::from_secs(30)) { return; }
        recent.insert(dev.to_string(), Instant::now());
    }
    PAIRING.lock().unwrap().insert(dev.to_string(), (false, ts, Instant::now()));
    publish();
    let name = LINKS.lock().unwrap().get(dev).map(|l| l.name.clone()).unwrap_or_default();
    phone::pair_requested(dev, &name);
}

fn trust(dev: &str) {
    PAIRING.lock().unwrap().remove(dev);
    let Some((name, cert, tablet, ip)) = LINKS.lock().unwrap().get(dev).map(|l| (l.name.clone(), l.cert.clone(), l.tablet, l.ip)) else { return };
    {
        let mut t = TRUSTED.lock().unwrap();
        t.insert(dev.to_string(), Trusted { name, cert, tablet, ip: Some(ip) });
        save_trusted(&t);
    }
    util::log("phone: paired");
    publish();
    phone::on_connect(dev);
}

// ----------------------------------------------------------------- pairing commands (UI)

pub fn request_pair(dev: &str) {
    let ts = util::unix_now();
    PAIRING.lock().unwrap().insert(dev.to_string(), (true, ts, Instant::now()));
    send(dev, packet("kdeconnect.pair", json!({ "pair": true, "timestamp": ts })));
    publish();
}

pub fn accept_pair(dev: &str) {
    send(dev, packet("kdeconnect.pair", json!({ "pair": true })));
    trust(dev);
}

pub fn reject_pair(dev: &str) {
    PAIRING.lock().unwrap().remove(dev);
    send(dev, packet("kdeconnect.pair", json!({ "pair": false })));
    publish();
}

pub fn unpair(dev: &str) {
    send(dev, packet("kdeconnect.pair", json!({ "pair": false })));
    PAIRING.lock().unwrap().remove(dev);
    if TRUSTED.lock().unwrap().remove(dev).is_some() { save_trusted(&TRUSTED.lock().unwrap()); }
    phone::on_disconnect(dev);
    publish();
}

// ----------------------------------------------------------------- payloads (files, icons, album art)

/// Offer `size` bytes from `read` to `dev`: listen on a payload port, put it in `p`, send `p`,
/// and stream the bytes when the device connects. `progress(done)` is called as data goes out.
pub fn send_payload(dev: &str, mut p: Value, size: u64, mut read: Box<dyn Read + Send>, mut progress: Box<dyn FnMut(u64) + Send>) -> bool {
    let Some(listener) = PAYLOAD_PORTS.clone().find_map(|port| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).ok()) else { return false };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else { return false };
    p["payloadSize"] = json!(size);
    p["payloadTransferInfo"] = json!({ "port": port });
    let expect = peer_cert(dev).unwrap_or_default();
    if !send(dev, p) { return false; }
    std::thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        let start = Instant::now();
        let sock = loop {
            match listener.accept() {
                Ok((s, _)) => break Some(s),
                Err(_) if start.elapsed() < Duration::from_secs(60) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break None,
            }
        };
        let Some(sock) = sock else { util::log("phone: nobody fetched the payload"); return };
        let _ = sock.set_nonblocking(false);
        // the uploader is the TLS server on a payload connection
        let res = (|| -> io::Result<()> {
            let mut tls = tls_server(sock)?;
            if tls.peer_cert() != expect { return Err(io::Error::other("unexpected certificate")); }
            let mut buf = vec![0u8; 64 * 1024];
            let mut done = 0u64;
            loop {
                let n = read.read(&mut buf)?;
                if n == 0 { break; }
                tls.send(&buf[..n])?;
                done += n as u64;
                progress(done);
            }
            if done == 0 { progress(0); }
            tls.conn.send_close_notify();
            while tls.conn.wants_write() { tls.conn.write_tls(&mut tls.sock)?; }
            Ok(())
        })();
        if let Err(e) = res { util::log(&format!("phone: upload failed: {e}")); }
    });
    true
}

/// Fetch the payload announced in packet `p` from `dev`, giving chunks to `sink`. Blocking.
pub fn fetch_payload(dev: &str, p: &Value, max: u64, mut sink: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<u64> {
    let ip = peer_ip(dev).ok_or_else(|| io::Error::other("not connected"))?;
    let port = p["payloadTransferInfo"]["port"].as_u64().ok_or_else(|| io::Error::other("no payload port"))? as u16;
    let size = p["payloadSize"].as_i64().unwrap_or(-1);
    if size > max as i64 { return Err(io::Error::other("payload too large")); }
    let expect = peer_cert(dev).unwrap_or_default();
    let sock = TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(5))?;
    // the downloader is the TLS client
    let mut tls = tls_client(sock)?;
    if tls.peer_cert() != expect { return Err(io::Error::other("unexpected certificate")); }
    tls.raw = true;
    let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(20)));
    let mut got = 0u64;
    loop {
        if !tls.buf.is_empty() {
            let chunk: Vec<u8> = tls.buf.drain(..).collect();
            got += chunk.len() as u64;
            if got > max { return Err(io::Error::other("payload too large")); }
            sink(&chunk)?;
        }
        if size >= 0 && got >= size as u64 { break; }
        match tls.pump() {
            Ok(true) => {}
            Ok(false) => { if !tls.buf.is_empty() { continue; } break; }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Err(e),
            Err(e) => { if got > 0 && size < 0 { break; } return Err(e); }
        }
    }
    Ok(got)
}

// ----------------------------------------------------------------- startup

pub fn spawn() {
    std::thread::spawn(|| {
        let _ = &*ME; // create the identity / certificate once
        // TCP: first free port from 1716
        let Some(listener) = (1716..=1764u16).find_map(|p| TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)).ok()) else {
            state::with(|st| st.phone_error = Some("Could not open a network port for the phone link".into()));
            return;
        };
        let tcp_port = listener.local_addr().map(|a| a.port()).unwrap_or(1716);
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() { std::thread::spawn(move || incoming(s)); }
        });
        let udp = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, UDP_PORT)) {
            Ok(u) => u,
            Err(e) => {
                util::log(&format!("phone: UDP {UDP_PORT} busy: {e}"));
                state::with(|st| st.phone_error = Some("Port 1716 is in use (is the KDE Connect desktop app running?)".into()));
                return;
            }
        };
        let _ = udp.set_broadcast(true);
        let _ = udp.set_read_timeout(Some(Duration::from_millis(1000)));
        util::log(&format!("phone link: listening on TCP {tcp_port} / UDP {UDP_PORT} as {}", ME.name));
        publish();
        let mut last_announce = Instant::now() - Duration::from_secs(3600);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if last_announce.elapsed() > Duration::from_secs(30) {
                last_announce = Instant::now();
                let me = format!("{}\n", identity(Some(tcp_port), None));
                let _ = udp.send_to(me.as_bytes(), (Ipv4Addr::BROADCAST, UDP_PORT));
                // paired phones on other networks (e.g. Tailscale): knock on their last address
                let known: Vec<IpAddr> = TRUSTED.lock().unwrap().iter().filter(|(id, _)| !LINKS.lock().unwrap().contains_key(*id)).filter_map(|(_, t)| t.ip).collect();
                for ip in known { let _ = udp.send_to(me.as_bytes(), SocketAddr::new(ip, UDP_PORT)); }
            }
            let Ok((n, from)) = udp.recv_from(&mut buf) else { continue };
            let Ok(p) = serde_json::from_slice::<Value>(&buf[..n]) else { continue };
            if p["type"] != "kdeconnect.identity" { continue; }
            let Some(dev) = p["body"]["deviceId"].as_str().map(String::from) else { continue };
            if dev == ME.id || LINKS.lock().unwrap().contains_key(&dev) { continue; }
            let Some(port) = p["body"]["tcpPort"].as_u64().filter(|p| (1..=65535).contains(p)) else { continue };
            if !local_peer(from.ip()) || ACTIVE.load(std::sync::atomic::Ordering::SeqCst) >= MAX_LINKS { continue; }
            {
                let mut dial = LAST_DIAL.lock().unwrap();
                if dial.len() > 256 { dial.retain(|_, t| t.elapsed() < Duration::from_secs(10)); }
                if dial.get(&dev).map(|t| t.elapsed() < Duration::from_secs(10)).unwrap_or(false) { continue; }
                dial.insert(dev.clone(), Instant::now());
            }
            if !CONNECTING.lock().unwrap().insert(dev.clone()) { continue; }
            let addr = SocketAddr::new(from.ip(), port as u16);
            std::thread::spawn(move || outgoing(addr, dev));
        }
    });
}

/// This PC's addresses the phone could use (LAN and, if present, Tailscale). No packets are sent.
pub fn local_ips() -> Vec<String> {
    static IPS: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut v = Vec::new();
        for probe in ["192.0.2.1:9", "100.100.100.100:53"] {
            if let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
                if s.connect(probe).is_ok() {
                    if let Ok(a) = s.local_addr() { let ip = a.ip().to_string(); if !v.contains(&ip) && !a.ip().is_unspecified() { v.push(ip); } }
                }
            }
        }
        v
    });
    IPS.clone()
}
