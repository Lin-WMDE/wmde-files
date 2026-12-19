// SPDX-License-Identifier: GPL-3.0-only
//
// WMDE: LAN device discovery for the `network:///` view (a Windows-like "Network
// neighbourhood"). Two best-effort, time-bounded, dependency-light sources:
//   * mDNS / DNS-SD via the system Avahi daemon (`avahi-browse`), and
//   * WS-Discovery (WSD) via a UDP multicast probe (+ an optional WS-Transfer Get
//     to read a device's friendly name).
// Results are merged and deduplicated by IPv4 address so each physical device shows
// up exactly once (no per-service-type duplication like Windows).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Kind of a discovered device, ordered by display priority (a device that offers
/// several services is shown as the highest-priority kind: a file server that also
/// advertises a web UI stays a `Computer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceKind {
    Computer,
    Printer,
    Scanner,
    Other,
}

impl DeviceKind {
    /// WMDE: the name of the kind, shown as the device's type in the list and the details.
    pub fn label(self) -> String {
        match self {
            Self::Computer => crate::fl!("device-computer"),
            Self::Printer => crate::fl!("device-printer"),
            Self::Scanner => crate::fl!("device-scanner"),
            Self::Other => crate::fl!("device-other"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Device {
    /// Display label (host or friendly name).
    pub name: String,
    /// IPv4 address, used both as the dedup key and to build the access URI.
    pub addr: String,
    pub kind: DeviceKind,
    /// URI to browse this device with, using the scheme of the service it actually
    /// advertises (`smb://`, `sftp://`, `ftp://`, `nfs://`, `dav://`). `None` when the
    /// device offers nothing browsable (a printer, say).
    pub open_uri: Option<String>,
    /// Web UI (a printer's admin page, a NAS front-end). Opened in a browser rather than
    /// navigated to in the file manager.
    pub web_url: Option<String>,
    /// One-line summary for the tooltip: address, host name and advertised services.
    pub details: String,
}

const WSD_MCAST: &str = "239.255.255.250:3702";
const MDNS_BUDGET_SECS: &str = "2";
const WSD_TIMEOUT: Duration = Duration::from_millis(1800);
const WSD_RECV_SLICE: Duration = Duration::from_millis(300);
const WSD_GET_BUDGET: Duration = Duration::from_millis(1500);

// ---------------------------------------------------------------------------
// Cache + background refresh
// ---------------------------------------------------------------------------
// network:/// renders the last cached result instantly and kicks a background refresh; the
// UI is pinged via the update channel when the refresh completes, so the view updates in
// place (a spinner shows only while the very first discovery is running).

/// How long a discovery result is considered fresh. Longer than the discovery time so the
/// update-triggered re-scan does not immediately kick another refresh (which would loop).
const CACHE_TTL: Duration = Duration::from_secs(10);

static CACHE: LazyLock<Mutex<Vec<Device>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static LAST_REFRESH: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));
static REFRESHING: AtomicBool = AtomicBool::new(false);
static UPDATE_CHANNEL: LazyLock<(UnboundedSender<()>, Mutex<Option<UnboundedReceiver<()>>>)> =
    LazyLock::new(|| {
        let (tx, rx) = unbounded_channel();
        (tx, Mutex::new(Some(rx)))
    });

/// The last discovered device list (empty before the first discovery completes).
pub fn cached_devices() -> Vec<Device> {
    CACHE.lock().unwrap().clone()
}

/// Whether a background discovery is currently running (drives the loading indicator).
pub fn is_refreshing() -> bool {
    REFRESHING.load(Ordering::Relaxed)
}

/// Kick a background discovery unless one is already running. Updates the cache and pings
/// the update channel on completion so the UI can re-scan network:///.
pub fn refresh_devices() {
    // Skip if the cache is still fresh - this is what stops the update-triggered re-scan
    // from kicking an endless chain of refreshes.
    if let Some(t) = *LAST_REFRESH.lock().unwrap() {
        if t.elapsed() < CACHE_TTL {
            return;
        }
    }
    if REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let devices = discover_devices();
        *CACHE.lock().unwrap() = devices;
        *LAST_REFRESH.lock().unwrap() = Some(Instant::now());
        REFRESHING.store(false, Ordering::SeqCst);
        let _ = UPDATE_CHANNEL.0.send(());
    });
}

/// Force a re-discovery even if the cache is still fresh - what an explicit user reload
/// (F5 / the address-bar refresh button) should do. A refresh already in flight is kept.
pub fn force_refresh_devices() {
    *LAST_REFRESH.lock().unwrap() = None;
    refresh_devices();
}

/// Take the single update receiver (consumed once by the app's discovery subscription).
pub fn take_update_receiver() -> Option<UnboundedReceiver<()>> {
    UPDATE_CHANNEL.1.lock().unwrap().take()
}

/// Discover LAN devices via mDNS and WSD concurrently, then merge + dedup by address.
/// Best-effort: any failing source contributes nothing rather than erroring.
fn discover_devices() -> Vec<Device> {
    let mdns = std::thread::spawn(mdns_avahi);
    let wsd = std::thread::spawn(wsd_probe);

    let mut by_addr: BTreeMap<String, Device> = BTreeMap::new();
    let mdns_devices = mdns.join().unwrap_or_default();
    let wsd_devices = wsd.join().unwrap_or_default();
    for device in mdns_devices.into_iter().chain(wsd_devices) {
        merge(&mut by_addr, device);
    }

    let mut devices: Vec<Device> = by_addr.into_values().collect();
    // Name any host still labelled by its bare IP (a WSD host whose WS-Transfer Get was
    // firewalled, or an SMB host without an mDNS name) via a NetBIOS node-status query -
    // reliable for Windows/Samba even with SMB1 browsing off. Run in parallel.
    let handles: Vec<_> = devices
        .iter()
        .enumerate()
        .filter(|(_, d)| looks_like_addr(&d.name))
        .map(|(i, d)| {
            let addr = d.addr.clone();
            std::thread::spawn(move || (i, netbios_name(&addr)))
        })
        .collect();
    for handle in handles {
        if let Ok((i, Some(name))) = handle.join() {
            devices[i].name = name;
        }
    }
    devices
}

/// NetBIOS node-status (NBSTAT) query over UDP 137 for a host's computer name. Works for
/// Windows/Samba hosts even when SMB1 browsing is off. Returns the unique workstation name.
fn netbios_name(ip: &str) -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(1200)))
        .ok()?;

    // Header: txn id, flags=0, qdcount=1, others 0.
    let mut query: Vec<u8> = vec![
        0x13, 0x37, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    // Question: first-level-encoded wildcard name "*" (+ 15 NUL bytes), then NBSTAT/IN.
    let mut raw = [0u8; 16];
    raw[0] = b'*';
    query.push(0x20); // encoded length
    for b in raw {
        query.push(0x41 + (b >> 4));
        query.push(0x41 + (b & 0x0f));
    }
    query.push(0x00); // name terminator
    query.extend_from_slice(&[0x00, 0x21, 0x00, 0x01]); // qtype NBSTAT, qclass IN

    socket.send_to(&query, (ip, 137)).ok()?;
    let mut buf = [0u8; 2048];
    let (n, _) = socket.recv_from(&mut buf).ok()?;
    let data = &buf[..n];

    // The type/class marker (00 21 00 01) appears in both the echoed question and the
    // answer RR; try each position and parse the one that yields a valid name table.
    let markers: Vec<usize> = (0..data.len().saturating_sub(3))
        .filter(|&i| data[i..i + 4] == [0x00, 0x21, 0x00, 0x01])
        .collect();
    for pos in markers {
        let rd = pos + 4 + 4 + 2; // skip type+class, ttl, rdlength
        let Some(&num) = data.get(rd) else { continue };
        let num = num as usize;
        if num == 0 || num > 100 {
            continue;
        }
        let mut p = rd + 1;
        let mut ok = true;
        let mut name_opt = None;
        for _ in 0..num {
            let (Some(name_bytes), Some(&suffix), Some(flags)) =
                (data.get(p..p + 15), data.get(p + 15), data.get(p + 16..p + 18))
            else {
                ok = false;
                break;
            };
            let is_group = flags[0] & 0x80 != 0;
            // The unique (non-group) name with suffix 0x00 is the computer name.
            if name_opt.is_none() && !is_group && suffix == 0x00 {
                let name = String::from_utf8_lossy(name_bytes).trim().to_string();
                if !name.is_empty() {
                    name_opt = Some(name);
                }
            }
            p += 18;
        }
        if ok {
            if let Some(name) = name_opt {
                return Some(name);
            }
        }
    }
    None
}

fn merge(map: &mut BTreeMap<String, Device>, device: Device) {
    if device.addr.is_empty() {
        return;
    }
    match map.get_mut(&device.addr) {
        Some(existing) => {
            // Keep the highest-priority kind (Computer < Printer < Scanner < Other).
            if device.kind < existing.kind {
                existing.kind = device.kind;
            }
            // Prefer a real name over a bare IP-address label.
            if existing.name.is_empty()
                || (looks_like_addr(&existing.name) && !looks_like_addr(&device.name))
            {
                existing.name = device.name;
            }
            // Keep the first known browsable/web URI; the other source only fills gaps.
            if existing.open_uri.is_none() {
                existing.open_uri = device.open_uri;
            }
            if existing.web_url.is_none() {
                existing.web_url = device.web_url;
            }
            // Both sources describe the same box - join their summaries. Each summary starts
            // with the shared address, so strip that prefix instead of repeating it.
            if !device.details.is_empty() {
                if existing.details.is_empty() {
                    existing.details = device.details;
                } else {
                    let extra = device
                        .details
                        .strip_prefix(existing.addr.as_str())
                        .map(|rest| rest.trim_start_matches([' ', '-']))
                        .unwrap_or(device.details.as_str());
                    if !extra.is_empty() && !existing.details.contains(extra) {
                        existing.details = format!("{} - {}", existing.details, extra);
                    }
                }
            }
        }
        None => {
            map.insert(device.addr.clone(), device);
        }
    }
}

fn looks_like_addr(name: &str) -> bool {
    name.parse::<IpAddr>().is_ok()
}

/// Classify a *raw* DNS-SD service type (avahi-browse is run with `-k`, so field[4]
/// is e.g. `_smb._tcp`, not the human-readable description).
fn kind_for_service(service_type: &str) -> DeviceKind {
    let s = service_type.to_ascii_lowercase();
    if s.contains("smb")
        || s.contains("_ssh.")
        || s.contains("sftp")
        || s.contains("afp")
        || s.contains("nfs")
        || s.contains("workstation")
    {
        DeviceKind::Computer
    } else if s.contains("scanner") || s.contains("uscan") {
        DeviceKind::Scanner
    } else if s.contains("printer") || s.contains("ipp") || s.contains("pdl") {
        DeviceKind::Printer
    } else {
        DeviceKind::Other
    }
}

/// The URI a service can be browsed with, plus a preference rank (lower wins) so a host
/// advertising several protocols is opened with the most useful one. Returns `None` for
/// services that are not browsable in a file manager (printers, web pages, ...).
fn access_uri(service_type: &str, addr: &str) -> Option<(u8, String)> {
    // Match the DNS-SD label exactly ("_<label>._tcp"), never a substring: "_tftp._udp" and
    // "_ftps._tcp" must not fall into the plain-ftp branch, nor "_webdavs" into "webdav".
    match service_label_key(service_type).as_str() {
        "smb" => Some((0, format!("smb://{addr}/"))),
        "sftp-ssh" | "ssh" => Some((1, format!("sftp://{addr}/"))),
        "ftp" => Some((2, format!("ftp://{addr}/"))),
        "ftps" => Some((2, format!("ftps://{addr}/"))),
        "afpovertcp" | "afp" => Some((3, format!("afp://{addr}/"))),
        "nfs" => Some((4, format!("nfs://{addr}/"))),
        "webdav" | "dav" => Some((5, format!("dav://{addr}/"))),
        "webdavs" | "davs" => Some((5, format!("davs://{addr}/"))),
        _ => None,
    }
}

/// The bare DNS-SD label of a service type: `_sftp-ssh._tcp` -> `sftp-ssh`.
fn service_label_key(service_type: &str) -> String {
    service_type
        .to_ascii_lowercase()
        .trim_start_matches('_')
        .split('.')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Short label for a service, used to build the tooltip summary.
fn service_label(service_type: &str) -> Option<&'static str> {
    // Label-exact, for the same reason as access_uri (no "_tftp" -> "FTP" mislabels).
    match service_label_key(service_type).as_str() {
        "smb" => Some("SMB"),
        "sftp-ssh" | "ssh" => Some("SSH"),
        "ftp" | "ftps" => Some("FTP"),
        "afpovertcp" | "afp" => Some("AFP"),
        "nfs" => Some("NFS"),
        "webdav" | "dav" | "webdavs" | "davs" => Some("WebDAV"),
        "tftp" => Some("TFTP"),
        "scanner" | "uscan" | "uscans" => Some("scan"),
        "printer" | "ipp" | "ipps" | "pdl-datastream" => Some("print"),
        "http" | "https" => Some("web"),
        _ => None,
    }
}

/// Read a `key=value` entry out of an avahi `-p` TXT blob (entries are quoted and the
/// values carry avahi's `\NNN` escaping).
fn txt_value(txt: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    // Entries are quoted ("k=v" "k=v"), so only match at an entry boundary - otherwise a
    // "key=" appearing inside ANOTHER entry's value (or a key merely ending in ours, like
    // "x-adminurl=") would be read as the value. The `i == 0` arm makes `i - 1` safe.
    let start = txt
        .match_indices(&needle)
        .find(|(i, _)| *i == 0 || txt.as_bytes()[i - 1] == b'"')
        .map(|(i, _)| i + needle.len())?;
    let rest = &txt[start..];
    let end = rest.find('"').unwrap_or(rest.len());
    let value = unescape_avahi(rest[..end].trim());
    (!value.is_empty()).then_some(value)
}

// ---------------------------------------------------------------------------
// mDNS / DNS-SD via avahi-browse
// ---------------------------------------------------------------------------

/// Query the system Avahi daemon for all advertised services and fold them into one
/// entry per host. Requires `avahi-browse` (avahi) + a running `avahi-daemon`.
fn mdns_avahi() -> Vec<Device> {
    // `timeout` bounds the run; `-a` all types, `-t` terminate after the cache dump,
    // `-r` resolve to host/address, `-p` machine-parseable, `-k` raw types (no db lookup,
    // so field[4] is the DNS-SD type rather than a localized description).
    let output = match Command::new("timeout")
        .arg(MDNS_BUDGET_SECS)
        .args(["avahi-browse", "-a", "-t", "-r", "-p", "-k"])
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            log::warn!("avahi-browse unavailable, skipping mDNS discovery: {err}");
            return Vec::new();
        }
    };

    // One accumulator per host - a host's many service records fold into a single device.
    struct Acc {
        name: String,
        addr: String,
        host: String,
        kind: DeviceKind,
        open_uri: Option<(u8, String)>,
        web_url: Option<String>,
        services: Vec<&'static str>,
    }
    let mut hosts: BTreeMap<String, Acc> = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        // Resolved records start with '=': =;iface;proto;name;type;domain;host;addr;port;txt...
        if !line.starts_with('=') {
            continue;
        }
        let fields: Vec<&str> = line.split(';').collect();
        if fields.len() < 9 {
            continue;
        }
        // Only IPv4 - link-local IPv6 addresses are not usable for an access URI.
        if fields[2] != "IPv4" {
            continue;
        }
        let name = unescape_avahi(fields[3]);
        let service_type = fields[4];
        let host = fields[6].trim_end_matches('.').to_string();
        let addr = fields[7].to_string();
        let port = fields[8];
        // A TXT value may itself contain ';', so rejoin everything past the port field.
        let txt = fields.get(9..).map(|rest| rest.join(";")).unwrap_or_default();
        if host.is_empty() {
            continue;
        }
        // Reject non-routable addresses (loopback / link-local / unspecified) so a
        // multi-homed self-advertisement can't yield e.g. an smb://127.0.0.1/ link.
        match addr.parse::<Ipv4Addr>() {
            Ok(ip) if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() => {}
            _ => continue,
        }
        let kind = kind_for_service(service_type);
        let entry = hosts.entry(host.clone()).or_insert_with(|| Acc {
            name: name.clone(),
            addr: addr.clone(),
            host: host.clone(),
            kind: DeviceKind::Other,
            open_uri: None,
            web_url: None,
            services: Vec::new(),
        });
        if kind < entry.kind {
            entry.kind = kind;
            // Prefer the name coming from the higher-priority service.
            if !name.is_empty() {
                entry.name = name.clone();
            }
        }
        if entry.name.is_empty() {
            entry.name = name;
        }
        if entry.addr.is_empty() {
            entry.addr = addr;
        }
        // Browse with the scheme the host actually advertises; best rank wins.
        if let Some((rank, uri)) = access_uri(service_type, &entry.addr) {
            let better = match &entry.open_uri {
                Some((best, _)) => rank < *best,
                None => true,
            };
            if better {
                entry.open_uri = Some((rank, uri));
            }
        }
        // Web UI: an explicit adminurl (printers publish one) beats a plain _http record.
        // The TXT record comes from an UNTRUSTED LAN device and this URL ends up as the
        // item's location, so only http(s) is accepted - an "adminurl=smb://attacker/share"
        // would otherwise become a mount target with a credential prompt wearing the
        // printer's name. A rejected adminurl falls through to the synthesized URL below.
        let admin_url = txt_value(&txt, "adminurl").filter(|url| {
            let lower = url.to_ascii_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        });
        if let Some(admin) = admin_url {
            if entry.web_url.is_none() {
                entry.web_url = Some(admin);
            }
        } else if entry.web_url.is_none() {
            let label = service_label_key(service_type);
            if label == "http" || label == "https" {
                // Elide only the port that is default FOR THIS scheme.
                let (scheme, default_port) = if label == "https" {
                    ("https", "443")
                } else {
                    ("http", "80")
                };
                entry.web_url = Some(if port.is_empty() || port == default_port {
                    format!("{scheme}://{}/", entry.addr)
                } else {
                    format!("{scheme}://{}:{port}/", entry.addr)
                });
            }
        }
        if let Some(label) = service_label(service_type) {
            if !entry.services.contains(&label) {
                entry.services.push(label);
            }
        }
    }

    hosts
        .into_values()
        .map(|acc| {
            let mut details = acc.addr.clone();
            if !acc.host.is_empty() && !acc.host.eq_ignore_ascii_case(&acc.name) {
                details.push_str(" - ");
                details.push_str(&acc.host);
            }
            if !acc.services.is_empty() {
                details.push_str(" - ");
                details.push_str(&acc.services.join(", "));
            }
            // A host classified as a computer that advertises no browsable protocol (only
            // _workstation._tcp, say) keeps the historical SMB default rather than becoming
            // an icon that does nothing when opened.
            let open_uri = acc.open_uri.map(|(_, uri)| uri).or_else(|| {
                matches!(acc.kind, DeviceKind::Computer).then(|| format!("smb://{}/", acc.addr))
            });
            Device {
                name: acc.name,
                addr: acc.addr,
                kind: acc.kind,
                open_uri,
                web_url: acc.web_url,
                details,
            }
        })
        .collect()
}

/// Unescape avahi's `-p` field encoding. Avahi escapes each raw byte >= 0x7f (and a few
/// specials) as `\NNN` decimal, and literal chars as `\<char>`. We must reassemble the
/// original *bytes* and decode UTF-8 once at the end - decoding each `\NNN` as its own
/// `char` would be Latin-1 and mangle Cyrillic/accented/CJK names.
fn unescape_avahi(field: &str) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(field.len());
    let mut buf = [0u8; 4];
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        let d1 = chars.clone().next();
        if d1.is_some_and(|c| c.is_ascii_digit()) {
            let digits: String = chars.clone().take(3).collect();
            if digits.len() == 3 && digits.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(byte) = digits.parse::<u8>() {
                    for _ in 0..3 {
                        chars.next();
                    }
                    out.push(byte);
                    continue;
                }
            }
        }
        if let Some(next) = chars.next() {
            out.extend_from_slice(next.encode_utf8(&mut buf).as_bytes());
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// WS-Discovery (WSD)
// ---------------------------------------------------------------------------

/// Send a WS-Discovery Probe on the LAN and collect responders. For each responder we
/// read its device kind from the ProbeMatch `<Types>` and (best-effort, in parallel)
/// its friendly name via a WS-Transfer Get, else fall back to the IP as the label.
fn wsd_probe() -> Vec<Device> {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(err) => {
            log::warn!("WSD: failed to bind UDP socket: {err}");
            return Vec::new();
        }
    };
    let _ = socket.set_multicast_ttl_v4(2);
    let _ = socket.set_read_timeout(Some(WSD_RECV_SLICE));

    let message_id = new_message_id();
    let probe = wsd_probe_envelope(&message_id);
    if let Err(err) = socket.send_to(probe.as_bytes(), WSD_MCAST) {
        log::warn!("WSD: failed to send probe: {err}");
        return Vec::new();
    }

    // ip -> (metadata transport URL, device kind from <Types>)
    let mut responders: BTreeMap<String, (Option<String>, DeviceKind)> = BTreeMap::new();
    let deadline = Instant::now() + WSD_TIMEOUT;
    let mut buf = vec![0u8; 65536];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((n, src)) => {
                let ip = match src.ip() {
                    IpAddr::V4(v4) => v4.to_string(),
                    // Skip IPv6 - not usable for an smb:// link and usually a dup of v4.
                    IpAddr::V6(_) => continue,
                };
                let body = String::from_utf8_lossy(&buf[..n]);
                let (xaddr, kind) = parse_probe_match(&body);
                let slot = responders
                    .entry(ip)
                    .or_insert((None, DeviceKind::Computer));
                // A later response carrying a metadata URL upgrades an earlier None.
                if slot.0.is_none() {
                    slot.0 = xaddr;
                }
                // Prefer a specific device kind (printer/scanner) over generic Computer.
                if slot.1 == DeviceKind::Computer && kind != DeviceKind::Computer {
                    slot.1 = kind;
                }
            }
            // Read slice timed out: keep looping until the overall deadline.
            Err(_) => {}
        }
    }

    // Resolve friendly names in parallel so N slow/firewalled endpoints cost about one
    // lookup instead of N (each lookup is itself wall-clock bounded).
    let handles: Vec<_> = responders
        .into_iter()
        .map(|(ip, (xaddr, kind))| {
            std::thread::spawn(move || {
                let name = xaddr
                    .as_deref()
                    .and_then(wsd_friendly_name)
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| ip.clone());
                // A WSD computer is a Windows/SMB host; printers and scanners are not browsable.
                let open_uri =
                    matches!(kind, DeviceKind::Computer).then(|| format!("smb://{ip}/"));
                let details = format!("{ip} - WS-Discovery");
                Device {
                    name,
                    addr: ip,
                    kind,
                    open_uri,
                    web_url: None,
                    details,
                }
            })
        })
        .collect();
    handles
        .into_iter()
        .filter_map(|handle| handle.join().ok())
        .collect()
}

fn wsd_probe_envelope(message_id: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:wsd="http://schemas.xmlsoap.org/ws/2005/04/discovery">
<soap:Header>
<wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>
<wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action>
<wsa:MessageID>{message_id}</wsa:MessageID>
</soap:Header>
<soap:Body><wsd:Probe/></soap:Body>
</soap:Envelope>"#
    )
}

/// Parse a WSD ProbeMatch/ResolveMatch for its metadata transport URL and device kind
/// (from `<Types>`: a printer advertises PrintDeviceType, a scanner ScanDeviceType, a
/// PC pub:Computer). Parses the document once.
fn parse_probe_match(body: &str) -> (Option<String>, DeviceKind) {
    let Ok(doc) = roxmltree::Document::parse(body) else {
        return (None, DeviceKind::Computer);
    };
    let xaddr = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "XAddrs")
        .and_then(|n| n.text())
        .and_then(pick_http_xaddr);
    let types = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "Types")
        .and_then(|n| n.text())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    // Check print before scan so a print+scan MFP resolves to Printer.
    let kind = if types.contains("print") {
        DeviceKind::Printer
    } else if types.contains("scan") {
        DeviceKind::Scanner
    } else {
        DeviceKind::Computer
    };
    (xaddr, kind)
}

/// Pick a usable http(s) transport URL out of a (space-separated) XAddrs list.
fn pick_http_xaddr(text: &str) -> Option<String> {
    let text = text.trim();
    text.split_whitespace()
        .find(|u| u.starts_with("http") && !u.contains('['))
        .map(str::to_string)
        .or_else(|| text.split_whitespace().next().map(str::to_string))
}

/// Best-effort WS-Transfer Get to read a device's friendly name from its metadata URL.
fn wsd_friendly_name(xaddr: &str) -> Option<String> {
    let (authority, path) = split_http_url(xaddr)?;
    // Resolve once (some XAddrs use a hostname); prefer IPv4.
    let addrs: Vec<SocketAddr> = authority.to_socket_addrs().ok()?.collect();
    let socket_addr = addrs
        .iter()
        .find(|a| a.is_ipv4())
        .copied()
        .or_else(|| addrs.first().copied())?;

    let mut stream = TcpStream::connect_timeout(&socket_addr, Duration::from_millis(700)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(1000)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(700)))
        .ok()?;

    let envelope = wsd_get_envelope();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/soap+xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{envelope}",
        envelope.len()
    );
    stream.write_all(request.as_bytes()).ok()?;

    // Bounded by an overall deadline (not just the per-read timeout) so a slow/dribbling
    // host cannot spin here forever.
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + WSD_GET_BUDGET;
    loop {
        if Instant::now() >= deadline {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                response.extend_from_slice(&chunk[..n]);
                if response.len() > 256 * 1024 {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    // WMDE: the body is split and de-chunked as bytes and decoded only afterwards. Chunk
    // sizes count bytes, and slicing already-decoded text by them panics as soon as a
    // boundary falls inside a multi-byte character - with `panic = "abort"` any host on
    // the LAN could kill the process that opened network:///.
    let split = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&response[..split]);
    let raw_body = &response[split + 4..];
    let chunked = headers.lines().any(|line| {
        let line = line.to_ascii_lowercase();
        line.starts_with("transfer-encoding:") && line.contains("chunked")
    });
    let body = if chunked {
        dechunk(raw_body)
    } else {
        raw_body.to_vec()
    };
    extract_friendly_name(&String::from_utf8_lossy(&body))
}

fn wsd_get_envelope() -> String {
    let message_id = new_message_id();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:wst="http://schemas.xmlsoap.org/ws/2004/09/transfer">
<soap:Header>
<wsa:Action>http://schemas.xmlsoap.org/ws/2004/09/transfer/Get</wsa:Action>
<wsa:MessageID>{message_id}</wsa:MessageID>
</soap:Header>
<soap:Body/>
</soap:Envelope>"#
    )
}

/// Read `<FriendlyName>` from a WSD device metadata (ThisDevice) response.
fn extract_friendly_name(body: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(body).ok()?;
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "FriendlyName")
        .and_then(|n| n.text())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Decode an HTTP/1.1 `Transfer-Encoding: chunked` body. Works on bytes: chunk sizes
/// count bytes, not characters.
fn dechunk(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = s.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&s[..eol]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(hex, 16) else {
            break;
        };
        let rest = &s[eol + 2..];
        if n == 0 {
            break;
        }
        let Some(data) = rest.get(..n) else {
            break;
        };
        out.extend_from_slice(data);
        s = rest[n..].strip_prefix(b"\r\n").unwrap_or(&[]);
    }
    out
}

/// Split `http://host[:port]/path...` into (`host:port`, `/path...`), defaulting the
/// port to the scheme's default when absent (`to_socket_addrs` needs `host:port`).
fn split_http_url(url: &str) -> Option<(String, String)> {
    let (rest, default_port) = if let Some(rest) = url.strip_prefix("http://") {
        (rest, "80")
    } else if let Some(rest) = url.strip_prefix("https://") {
        (rest, "443")
    } else {
        return None;
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority.to_string(), format!("/{path}")),
        None => (rest.to_string(), "/".to_string()),
    };
    let authority = if authority.contains(':') {
        authority
    } else {
        format!("{authority}:{default_port}")
    };
    Some((authority, path))
}

/// A unique `urn:uuid:` MessageID for a WSD message. WSD only requires uniqueness, not a
/// canonical UUID, so this is derived from time + pid + a counter (no uuid crate needed).
fn new_message_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    let a = (nanos >> 32) as u32;
    let b = nanos as u16;
    let c = 0x4000 | (n & 0x0fff) as u16; // version-4 nibble
    let d = 0x8000 | (pid & 0x3fff) as u16; // variant bits
    let e = ((pid << 20) ^ nanos ^ (n << 8)) & 0xffff_ffff_ffff;
    format!("urn:uuid:{a:08x}-{b:04x}-{c:04x}-{d:04x}-{e:012x}")
}

#[cfg(test)]
mod tests {
    use super::dechunk;

    #[test]
    fn dechunk_joins_chunks() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2;ext\r\nde\r\n0\r\n\r\n"), b"abcde");
    }

    #[test]
    fn dechunk_splits_a_character_without_panicking() {
        // "Д" is two bytes; the first chunk ends after its first byte.
        let body = b"1\r\n\xd0\r\n1\r\n\x94\r\n0\r\n\r\n";
        assert_eq!(String::from_utf8_lossy(&dechunk(body)), "Д");
    }

    #[test]
    fn dechunk_stops_on_a_short_or_broken_body() {
        assert_eq!(dechunk(b"5\r\nab"), b"");
        assert_eq!(dechunk(b"zz\r\nab\r\n"), b"");
        assert_eq!(dechunk(b"2\r\n\xff\xfe\r\n1\r\n"), b"\xff\xfe");
    }
}
