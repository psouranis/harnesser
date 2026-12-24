//! The only two ways out of a box. Both run in `harn`, outside the box, and
//! listen on localhost for as long as the agent runs.
//!
//! [`ModelAccess`] forwards model calls and adds the real key to them, so the
//! box never holds one. [`SiteProxy`] lets HTTPS through to a list of sites.

use crate::error::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

const MAX_HEAD: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 128;
/// How many different blocked sites are remembered for the summary.
const MAX_BLOCKED: usize = 100;
const PATIENCE: Duration = Duration::from_secs(30);

/// Names for the sites a toolchain downloads packages from.
const SITE_GROUPS: [(&str, &[&str]); 4] = [
    ("go", &["proxy.golang.org", "sum.golang.org"]),
    ("node", &["registry.npmjs.org"]),
    ("python", &["files.pythonhosted.org", "pypi.org"]),
    ("rust", &["index.crates.io", "static.crates.io"]),
];

/// A secret that does not show up in debug output.
#[derive(Clone, Eq, PartialEq)]
pub struct Key(String);

impl Key {
    /// `None` for text that cannot be sent in a header.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && text.bytes().all(|byte| (b' '..=b'~').contains(&byte)))
            .then(|| Self(text.to_string()))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("Key(..)")
    }
}

/// What a provider wants to see with each call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Auth {
    pub key: Option<Key>,
    /// Sent along with the key, whatever the box says in them.
    pub headers: Vec<(String, Key)>,
}

/// Asked for every call, because some keys expire. `None` when signed out.
pub type Login = Arc<dyn Fn() -> Option<Auth> + Send + Sync>;

/// A model provider: where its calls go, and the login they need.
#[derive(Clone)]
pub struct ModelApi {
    pub id: String,
    /// Base URLs by the start of the request path; the first match wins.
    pub routes: Vec<(String, String)>,
    /// `None` for one that needs no login, such as a local server.
    pub login: Option<Login>,
}

/// Where a box sends its model calls, and the stand-in for the real keys.
pub struct ModelAccess {
    service: Service,
    token: Key,
    ids: BTreeSet<String>,
}

impl ModelAccess {
    pub fn start(apis: Vec<ModelApi>) -> Result<Self> {
        let token = random_token()?;
        let ids = apis.iter().map(|api| api.id.clone()).collect();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // Following one could hand the key to another host.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // The provider may be closing an idle connection just as a call
            // goes out on it, and a call cannot be sent twice.
            .max_idle_connections(0)
            .timeout_connect(Some(PATIENCE))
            .build();
        let client = ureq::Agent::new_with_config(config);
        let secret = token.clone();
        let service = Service::start(move |stream| forward(stream, &client, &apis, &secret))?;
        Ok(Self {
            service,
            token,
            ids,
        })
    }

    /// The address to use instead of provider `id`'s own.
    pub fn url(&self, id: &str) -> Option<String> {
        self.ids
            .contains(id)
            .then(|| format!("http://127.0.0.1:{}/{id}", self.service.port))
    }

    /// What to use as the key. Worthless anywhere else, and after this launch.
    pub fn token(&self) -> &str {
        &self.token.0
    }
}

/// An HTTPS proxy that only connects to the sites it was given.
pub struct SiteProxy {
    service: Service,
    blocked: Arc<Mutex<BTreeMap<String, u32>>>,
}

impl SiteProxy {
    pub fn start(sites: BTreeSet<String>) -> Result<Self> {
        Self::with(sites, connect)
    }

    fn with(
        sites: BTreeSet<String>,
        connect: impl Fn(&str) -> Option<TcpStream> + Send + Sync + 'static,
    ) -> Result<Self> {
        let blocked = Arc::new(Mutex::new(BTreeMap::new()));
        let seen = Arc::clone(&blocked);
        let service = Service::start(move |stream| tunnel(stream, &sites, &connect, &seen))?;
        Ok(Self { service, blocked })
    }

    pub fn port(&self) -> u16 {
        self.service.port
    }

    /// Sites the box asked for and did not get, with how often.
    pub fn blocked(&self) -> BTreeMap<String, u32> {
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The sites `text` stands for: comma-separated names, or groups like `rust`.
pub fn parse_sites(text: &str) -> Result<BTreeSet<String>> {
    let mut sites = BTreeSet::new();
    for item in text.split(',').map(str::trim) {
        if let Some((_, group)) = SITE_GROUPS.iter().find(|(name, _)| *name == item) {
            sites.extend(group.iter().map(|site| site.to_string()));
        } else {
            sites.insert(site_name(item).ok_or_else(|| {
                Error::InvalidInput(format!(
                    "{item:?} is not a site: use a name like github.com, or go, node, python, rust"
                ))
            })?);
        }
    }
    Ok(sites)
}

/// `text` as a lowercase domain name. Not an address or a single word: those
/// name machines on your own network.
fn site_name(text: &str) -> Option<String> {
    let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    let valid = name.len() <= 253
        && labels.len() > 1
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        && labels
            .last()
            .is_some_and(|label| label.starts_with(|ch: char| ch.is_ascii_alphabetic()));
    valid.then_some(name)
}

fn random_token() -> Result<Key> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|err| Error::io("read /dev/urandom", err))?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Key(format!("harn-box-{hex}")))
}

/// A localhost port that gives each connection its own thread. Closes, and
/// lets go of the keys, when dropped.
struct Service {
    port: u16,
    closed: Arc<AtomicBool>,
}

impl Service {
    fn start(serve: impl Fn(TcpStream) -> io::Result<()> + Send + Sync + 'static) -> Result<Self> {
        let failed = |err| Error::io("listen on localhost", err);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(failed)?;
        let port = listener.local_addr().map_err(failed)?.port();
        let closed = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&closed);
        let serve = Arc::new(serve);
        let open = Arc::new(AtomicUsize::new(0));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let slot = Slot::take(&open);
                if open.load(Ordering::SeqCst) > MAX_CONNECTIONS {
                    continue;
                }
                let serve = Arc::clone(&serve);
                // A failed connection is the agent's to notice, not harn's.
                let _ = thread::Builder::new().spawn(move || {
                    let _slot = slot;
                    let _ = serve(stream);
                });
            }
        });
        Ok(Self { port, closed })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        // Wakes the thread, which waits for a connection.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

/// Counts a connection for as long as it lives.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(open: &Arc<AtomicUsize>) -> Self {
        open.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(open))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct Head {
    method: String,
    target: String,
    /// Names in lowercase.
    headers: Vec<(String, String)>,
}

impl Head {
    /// Reads up to the empty line; the second part is what came after it.
    /// Later reads have the same limit on how long they wait.
    fn read(stream: &mut TcpStream) -> io::Result<(Self, Vec<u8>)> {
        stream.set_read_timeout(Some(PATIENCE))?;
        let mut data = Vec::new();
        let mut buffer = [0; 8192];
        let mut seen = 0;
        let end = loop {
            let new = &data[seen..];
            if let Some(at) = new.windows(4).position(|part| part == b"\r\n\r\n") {
                break seen + at;
            }
            seen = data.len().saturating_sub(3);
            if data.len() > MAX_HEAD {
                return Err(io::ErrorKind::InvalidData.into());
            }
            match stream.read(&mut buffer)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                count => data.extend_from_slice(&buffer[..count]),
            }
        };
        let rest = data.split_off(end + 4);
        let head = std::str::from_utf8(&data[..end])
            .ok()
            .and_then(Self::parse)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok((head, rest))
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.split("\r\n");
        let mut start = lines.next()?.split(' ');
        let (method, target) = (start.next()?, start.next()?);
        if !start.next()?.starts_with("HTTP/1.") || start.next().is_some() {
            return None;
        }
        let headers = lines
            .map(|line| {
                let (name, value) = line.split_once(':')?;
                let clean = !name.is_empty()
                    && name.bytes().all(|byte| byte.is_ascii_graphic())
                    && !value.contains(|ch: char| ch.is_control() && ch != '\t');
                clean.then(|| (name.to_ascii_lowercase(), value.trim().to_string()))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            method: method.to_string(),
            target: target.to_string(),
            headers,
        })
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(found, _)| found == name)
            .map(|(_, value)| value.as_str())
    }
}

fn refuse(mut stream: TcpStream, status: &str, message: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{message}",
        message.len()
    )
}

/// Headers that may carry a key, and how each writes one.
const KEY_HEADERS: [(&str, &str); 4] = [
    ("authorization", "Bearer "),
    ("x-api-key", ""),
    ("x-goog-api-key", ""),
    ("api-key", ""),
];

/// Headers that are about one connection, or that would identify the caller.
const DROPPED_HEADERS: [&str; 13] = [
    "connection",
    "content-length",
    "cookie",
    "expect",
    "host",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "set-cookie",
    "te",
    "transfer-encoding",
    "upgrade",
];

fn forward(
    mut stream: TcpStream,
    client: &ureq::Agent,
    apis: &[ModelApi],
    token: &Key,
) -> io::Result<()> {
    let (head, rest) = Head::read(&mut stream)?;
    let Some((key_header, prefix)) = KEY_HEADERS.into_iter().find(|(name, prefix)| {
        head.all(name)
            .any(|value| value.strip_prefix(prefix) == Some(&token.0))
    }) else {
        return refuse(stream, "401 Unauthorized", "harn: not this box's key");
    };
    if !matches!(head.method.as_str(), "GET" | "POST") {
        return refuse(stream, "405 Method Not Allowed", "harn: GET and POST only");
    }
    let Some((url, api)) = destination(apis, &head.target) else {
        return refuse(stream, "403 Forbidden", "harn: not a model address");
    };
    let mut lengths = head.all("content-length");
    let length = match (lengths.next(), lengths.next()) {
        (None, _) => Some(0),
        (Some(length), None) => length.parse::<u64>().ok(),
        _ => None,
    };
    let (Some(length), None) = (length, head.all("transfer-encoding").next()) else {
        return refuse(stream, "411 Length Required", "harn: needs one length");
    };

    let auth = match &api.login {
        Some(login) => match login() {
            Some(auth) => Some(auth),
            None => {
                let message = format!(
                    "harn: the login for {} has expired; renew it outside",
                    api.id
                );
                return refuse(stream, "503 Service Unavailable", &message);
            }
        },
        None => None,
    };

    let mut request = ureq::http::Request::builder()
        .method(head.method.as_str())
        .uri(&url);
    let mut added = &[][..];
    if let Some(auth) = &auth {
        added = &auth.headers;
        let given = added.iter().any(|(name, _)| name == key_header);
        if let (Some(key), false) = (&auth.key, given) {
            request = request.header(key_header, format!("{prefix}{}", key.0));
        }
    }
    for (name, value) in added {
        request = request.header(name, &value.0);
    }
    for (name, value) in &head.headers {
        let is_key = KEY_HEADERS.iter().any(|(key, _)| key == name);
        let is_added = added.iter().any(|(own, _)| own == name);
        if !is_key && !is_added && !DROPPED_HEADERS.contains(&name.as_str()) {
            request = request.header(name, value);
        }
    }
    let answer = if head.method == "POST" {
        let mut body = rest.as_slice().chain(stream.try_clone()?).take(length);
        request
            .header("content-length", length)
            .body(ureq::SendBody::from_reader(&mut body))
            .map_err(ureq::Error::from)
            .and_then(|request| client.run(request))
    } else {
        request
            .body(())
            .map_err(ureq::Error::from)
            .and_then(|request| client.run(request))
    };
    let Ok(answer) = answer else {
        let message = "harn: cannot reach the model provider";
        return refuse(stream, "502 Bad Gateway", message);
    };

    let (parts, body) = answer.into_parts();
    let mut start = format!("HTTP/1.1 {}\r\n", parts.status.as_u16()).into_bytes();
    for (name, value) in &parts.headers {
        if !DROPPED_HEADERS.contains(&name.as_str()) {
            start.extend_from_slice(name.as_str().as_bytes());
            start.extend_from_slice(b": ");
            start.extend_from_slice(value.as_bytes());
            start.extend_from_slice(b"\r\n");
        }
    }
    let empty = matches!(parts.status.as_u16(), 204 | 304);
    if !empty {
        // In chunks, so that an answer cut short does not look complete.
        start.extend_from_slice(b"transfer-encoding: chunked\r\n");
    }
    start.extend_from_slice(b"connection: close\r\n\r\n");
    stream.write_all(&start)?;
    if empty {
        return Ok(());
    }
    let mut body = body.into_reader();
    let mut buffer = [0; 16 * 1024];
    loop {
        let count = body.read(&mut buffer)?;
        let mut chunk = format!("{count:x}\r\n").into_bytes();
        chunk.extend_from_slice(&buffer[..count]);
        chunk.extend_from_slice(b"\r\n");
        stream.write_all(&chunk)?;
        if count == 0 {
            return Ok(());
        }
    }
}

/// The real URL and provider for `/<provider>/<path>`. The path cannot climb
/// out of the provider's base URL: the key may be good for more than models.
fn destination<'a>(apis: &'a [ModelApi], target: &str) -> Option<(String, &'a ModelApi)> {
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    let (id, path) = path
        .strip_prefix('/')?
        .split_at_checked(path.strip_prefix('/')?.find('/')?)?;
    let plain = path.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'/' | b'-' | b'.' | b'_' | b'~' | b':' | b'@' | b'+' | b','
            )
    });
    let climbs = path[1..]
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."));
    let query_ok = query.is_none_or(|query| {
        query
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'#' | b'"' | b'<' | b'>'))
    });
    if !plain || climbs || !query_ok {
        return None;
    }
    let api = apis.iter().find(|api| api.id == id)?;
    let (_, base) = api
        .routes
        .iter()
        .find(|(start, _)| path.starts_with(start.as_str()))?;
    let query = query.map(|query| format!("?{query}")).unwrap_or_default();
    Some((format!("{}{path}{query}", base.trim_end_matches('/')), api))
}

fn tunnel(
    mut stream: TcpStream,
    sites: &BTreeSet<String>,
    connect: &dyn Fn(&str) -> Option<TcpStream>,
    blocked: &Mutex<BTreeMap<String, u32>>,
) -> io::Result<()> {
    let count = |site: String| {
        let mut blocked = blocked.lock().unwrap_or_else(PoisonError::into_inner);
        if blocked.len() < MAX_BLOCKED || blocked.contains_key(&site) {
            *blocked.entry(site).or_default() += 1;
        }
    };
    let (head, rest) = Head::read(&mut stream)?;
    let (host, https) = match head.target.strip_prefix("http://") {
        // Plain HTTP: refused, but worth a line in the summary.
        Some(url) => (url.split(['/', '?', ':']).next().unwrap_or(url), false),
        None => match head.target.rsplit_once(':') {
            Some((host, port)) => (host, head.method == "CONNECT" && port == "443"),
            None => (head.target.as_str(), false),
        },
    };
    let Some(site) = site_name(host) else {
        let message = "harn: this box can only reach sites by name";
        return refuse(stream, "403 Forbidden", message);
    };
    if !sites.contains(&site) {
        let message = format!("harn: {site} is not on this box's list of allowed sites");
        count(site);
        return refuse(stream, "403 Forbidden", &message);
    }
    if !https {
        return refuse(stream, "403 Forbidden", "harn: this box can only use HTTPS");
    }
    let Some(site_stream) = connect(&site) else {
        let message = format!("harn: cannot reach {site} on the internet");
        return refuse(stream, "502 Bad Gateway", &message);
    };
    stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
    // Many sites share a server, which goes by the name it is asked for here.
    let (hello, asked) = read_hello(&mut stream, rest)?;
    let asked = asked.as_deref().and_then(site_name);
    if asked.as_ref() != Some(&site) {
        asked.into_iter().for_each(count);
        return Ok(());
    }
    // From here on, a quiet connection is a normal one.
    stream.set_read_timeout(None)?;
    (&site_stream).write_all(&hello)?;
    let (from_box, to_site) = (stream.try_clone()?, site_stream.try_clone()?);
    let upload = thread::Builder::new().spawn(move || pipe(from_box, to_site))?;
    pipe(site_stream, stream);
    let _ = upload.join();
    Ok(())
}

fn connect(site: &str) -> Option<TcpStream> {
    let addresses: Vec<SocketAddr> = (site, 443).to_socket_addrs().ok()?.collect();
    addresses
        .iter()
        .filter(|address| is_public(address.ip()))
        .find_map(|address| TcpStream::connect_timeout(address, PATIENCE).ok())
}

/// Reads the message that opens a TLS connection. Returns everything read so
/// far, and the one site it asks for.
fn read_hello(stream: &mut TcpStream, mut data: Vec<u8>) -> io::Result<(Vec<u8>, Option<String>)> {
    let mut buffer = [0; 8192];
    // The message may be spread over several records.
    let (mut message, mut seen) = (Vec::new(), 0);
    loop {
        let mut records = Fields(&data[seen..]);
        while let Some(kind) = records.0.first() {
            if *kind != 22 {
                return Ok((data, None));
            }
            let Some(record) = records.take(3).and_then(|_| records.sized(2)) else {
                break;
            };
            seen = data.len() - records.0.len();
            message.extend_from_slice(record);
            if record.is_empty() || message[0] != 1 {
                return Ok((data, None));
            }
            if let Some(hello) = Fields(&message[1..]).sized(3) {
                return Ok((data, named_site(hello)));
            }
        }
        if data.len() > MAX_HEAD {
            return Ok((data, None));
        }
        match stream.read(&mut buffer)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            count => data.extend_from_slice(&buffer[..count]),
        }
    }
}

/// The one site a TLS ClientHello names.
fn named_site(hello: &[u8]) -> Option<String> {
    let mut hello = Fields(hello);
    hello.take(2 + 32)?; // Version and random.
    hello.sized(1)?; // Session.
    hello.sized(2)?; // Ciphers.
    hello.sized(1)?; // Compression.
    let mut extensions = Fields(hello.sized(2)?);
    let mut found = None;
    while !extensions.0.is_empty() {
        let kind = extensions.take(2)?;
        let body = extensions.sized(2)?;
        if kind == [0, 0] {
            let mut names = Fields(Fields(body).sized(2)?);
            let (kind, name) = (names.take(1)?, names.sized(2)?);
            if found.is_some() || kind != [0] || !names.0.is_empty() {
                return None;
            }
            found = Some(String::from_utf8(name.to_vec()).ok()?);
        }
    }
    found
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (field, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(field)
    }

    /// A field that starts with its own length, `width` bytes wide.
    fn sized(&mut self, width: usize) -> Option<&'a [u8]> {
        let length = self.take(width)?;
        self.take(
            length
                .iter()
                .fold(0, |sum, byte| sum << 8 | usize::from(*byte)),
        )
    }
}

/// Copies until either side closes, then passes the end on.
fn pipe(mut from: TcpStream, mut to: TcpStream) {
    if io::copy(&mut from, &mut to).is_err() {
        // One side is gone, so the other direction has no use either.
        let _ = from.shutdown(std::net::Shutdown::Both);
        let _ = to.shutdown(std::net::Shutdown::Both);
    } else {
        let _ = to.shutdown(std::net::Shutdown::Write);
    }
}

/// Whether `ip` is out on the internet, not this machine, the local network or
/// a private one such as Tailscale's.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || ip.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (18..20).contains(&b)))
        }
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

/// Global unicast, without the ranges that wrap an IPv4 address.
fn is_public_v6(ip: Ipv6Addr) -> bool {
    let [first, second, ..] = ip.segments();
    (0x2000..0x4000).contains(&first)
        && first != 0x2002
        && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// A server that answers every request with `answer`, sent in two parts,
    /// and hands over what it was asked.
    fn server(answer: &'static [&'static str]) -> (u16, mpsc::Receiver<(Head, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (head, mut body) = Head::read(&mut stream).unwrap();
                let length: usize = head
                    .all("content-length")
                    .next()
                    .map_or(0, |length| length.parse().unwrap());
                let mut more = vec![0; length.saturating_sub(body.len())];
                stream.read_exact(&mut more).unwrap();
                body.extend(more);
                send.send((head, body)).unwrap();
                for part in answer {
                    stream.write_all(part.as_bytes()).unwrap();
                    thread::sleep(Duration::from_millis(300));
                }
            }
        });
        (port, receive)
    }

    fn access(port: u16) -> ModelAccess {
        access_with(port, true)
    }

    fn access_with(port: u16, signed_in: bool) -> ModelAccess {
        let base = |path: &str| format!("http://127.0.0.1:{port}{path}");
        ModelAccess::start(vec![ModelApi {
            id: "acme".into(),
            routes: vec![
                ("/messages".into(), base("/anthropic/v1")),
                ("/".into(), base("/openai/v1/")),
            ],
            login: Some(Arc::new(move || {
                signed_in.then(|| Auth {
                    key: Key::new("real-key\n"),
                    headers: vec![("x-org".into(), Key::new("mine").unwrap())],
                })
            })),
        }])
        .unwrap()
    }

    fn ask(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    const SOON: Duration = Duration::from_secs(10);
    const OK: &[&str] = &["HTTP/1.1 200 OK\r\ncontent-length: 2\r\nset-cookie: a=b\r\n\r\nhi"];

    #[test]
    fn model_calls_get_the_real_key_and_the_box_does_not() {
        let (port, asked) = server(OK);
        let access = access(port);
        let token = access.token().to_string();
        assert!(token.len() > 60 && !token.contains("real-key"));
        assert_eq!(
            access.url("acme").unwrap(),
            format!("http://127.0.0.1:{}/acme", access.service.port)
        );
        assert!(access.url("other").is_none());

        let answer = ask(
            access.service.port,
            &format!(
                "POST /acme/chat/completions?beta=1 HTTP/1.1\r\nHost: x\r\nCookie: c\r\n\
                 Authorization: Bearer {token}\r\nX-Api-Key: mine\r\nX-Session: 7\r\nX-Org: other\r\n\
                 Content-Length: 5\r\n\r\nhello"
            ),
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("2\r\nhi\r\n0\r\n\r\n"), "{answer}");
        assert!(!answer.contains("cookie") && !answer.contains("real-key"));
        let (head, body) = asked.recv_timeout(SOON).unwrap();
        assert_eq!(head.target, "/openai/v1/chat/completions?beta=1");
        assert_eq!(body, b"hello");
        assert_eq!(
            head.all("authorization").collect::<Vec<_>>(),
            ["Bearer real-key"]
        );
        assert_eq!(head.all("x-session").collect::<Vec<_>>(), ["7"]);
        assert_eq!(head.all("x-org").collect::<Vec<_>>(), ["mine"]);
        assert_eq!(
            head.all("x-api-key").count() + head.all("cookie").count(),
            0
        );

        // The other way to send a key, to the other address.
        ask(
            access.service.port,
            &format!(
                "POST /acme/messages HTTP/1.1\r\nx-api-key: {token}\r\ncontent-length: 0\r\n\r\n"
            ),
        );
        let (head, _) = asked.recv_timeout(SOON).unwrap();
        assert_eq!(head.target, "/anthropic/v1/messages");
        assert_eq!(head.all("x-api-key").collect::<Vec<_>>(), ["real-key"]);
        assert_eq!(head.all("authorization").count(), 0);
        assert_eq!(format!("{:?}", Key::new("real-key")), "Some(Key(..))");
    }

    #[test]
    fn the_key_only_goes_to_the_providers_own_address() {
        let (port, asked) = server(OK);
        let access = access(port);
        let token = access.token();
        for (line, headers, status) in [
            ("GET /acme/models", String::new(), "401"),
            (
                "GET /acme/models",
                "authorization: Bearer x\r\n".into(),
                "401",
            ),
            ("GET /acme/models", format!("x-other: {token}\r\n"), "401"),
            (
                "GET /acme/../../account",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "GET /acme/%2e%2e/account",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "GET /acme/..\\account",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "GET /acme//evil.example/x",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "GET /acme@evil.example/x",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "GET /other/models",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            ("GET /acme", format!("x-api-key: {token}\r\n"), "403"),
            (
                "GET http://evil.example/x",
                format!("x-api-key: {token}\r\n"),
                "403",
            ),
            (
                "DELETE /acme/models",
                format!("x-api-key: {token}\r\n"),
                "405",
            ),
            (
                "POST /acme/responses",
                format!("x-api-key: {token}\r\ntransfer-encoding: chunked\r\n"),
                "411",
            ),
            (
                "POST /acme/responses",
                format!("x-api-key: {token}\r\ncontent-length: 1\r\ncontent-length: 2\r\n"),
                "411",
            ),
        ] {
            let answer = ask(
                access.service.port,
                &format!("{line} HTTP/1.1\r\n{headers}\r\n"),
            );
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{line}: {answer}"
            );
        }
        let signed_out = access_with(port, false);
        let answer = ask(
            signed_out.service.port,
            &format!(
                "GET /acme/models HTTP/1.1\r\nx-api-key: {}\r\n\r\n",
                signed_out.token()
            ),
        );
        assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
        assert!(asked.try_recv().is_err(), "something was sent on");
    }

    #[test]
    fn redirects_are_not_followed() {
        let (elsewhere, asked) = server(OK);
        let answer: &'static str = Box::leak(
            format!(
                "HTTP/1.1 307 Go\r\nlocation: http://127.0.0.1:{elsewhere}/x\r\n\
                 content-length: 0\r\n\r\n"
            )
            .into_boxed_str(),
        );
        let (port, _requests) = server(Box::leak(Box::new([answer])));
        let access = access(port);
        let answer = ask(
            access.service.port,
            &format!(
                "POST /acme/responses HTTP/1.1\r\nx-api-key: {}\r\ncontent-length: 1\r\n\r\nx",
                access.token()
            ),
        );
        assert!(answer.starts_with("HTTP/1.1 307"), "{answer}");
        assert!(asked.try_recv().is_err(), "the key followed a redirect");
    }

    #[test]
    fn answers_stream_and_one_cut_short_does_not_look_complete() {
        let (port, _requests) = server(&[
            "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nfirst",
            "second",
        ]);
        let access = access(port);
        let mut stream = TcpStream::connect(("127.0.0.1", access.service.port)).unwrap();
        write!(
            stream,
            "GET /acme/models HTTP/1.1\r\nx-api-key: {}\r\n\r\n",
            access.token()
        )
        .unwrap();
        let mut seen = String::new();
        let mut buffer = [0; 1024];
        while !seen.contains("first") {
            let count = stream.read(&mut buffer).unwrap();
            seen.push_str(std::str::from_utf8(&buffer[..count]).unwrap());
        }
        assert!(!seen.contains("second"), "not streamed: {seen}");
        let _ = stream.read_to_string(&mut seen);
        assert!(seen.contains("second"), "{seen}");
        assert!(!seen.ends_with("0\r\n\r\n"), "{seen}");
    }

    #[test]
    fn only_listed_sites_are_let_through_and_the_rest_is_counted() {
        let proxy = SiteProxy::start(parse_sites("ok.example").unwrap()).unwrap();
        for (line, status) in [
            ("CONNECT evil.example:443", "403"),
            ("CONNECT EVIL.example.:443", "403"),
            ("CONNECT sub.ok.example:443", "403"),
            ("CONNECT ok.example:22", "403"),
            ("CONNECT 127.0.0.1:443", "403"),
            ("CONNECT [::1]:443", "403"),
            ("CONNECT localhost:443", "403"),
            ("GET http://plain.example/x", "403"),
            ("GET http://ok.example/x", "403"),
            // Listed, but `.example` names never resolve.
            ("CONNECT ok.example:443", "502"),
        ] {
            let answer = ask(proxy.port(), &format!("{line} HTTP/1.1\r\n\r\n"));
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{line}: {answer}"
            );
        }
        let blocked: Vec<_> = proxy.blocked().into_iter().collect();
        assert_eq!(
            blocked,
            [
                ("evil.example".to_string(), 2),
                ("plain.example".to_string(), 1),
                ("sub.ok.example".to_string(), 1),
            ]
        );
    }

    /// A ClientHello with these server names, one extension each.
    fn hello(names: &[&str]) -> Vec<u8> {
        let sized = |width: usize, body: &[u8]| {
            let mut field = body.len().to_be_bytes()[8 - width..].to_vec();
            field.extend_from_slice(body);
            field
        };
        let mut extensions = vec![0, 43, 0, 3, 2, 3, 4];
        for name in names {
            let entry = [vec![0], sized(2, name.as_bytes())].concat();
            extensions.extend([vec![0, 0], sized(2, &sized(2, &entry))].concat());
        }
        let body = [
            vec![3, 3],
            vec![7; 32],
            sized(1, &[1; 32]),
            sized(2, &[19, 1]),
            sized(1, &[0]),
            sized(2, &extensions),
        ]
        .concat();
        [vec![1], sized(3, &body)].concat()
    }

    fn records(message: &[u8], size: usize) -> Vec<u8> {
        message
            .chunks(size)
            .flat_map(|part| [&[22, 3, 1, 0, part.len() as u8][..], part].concat())
            .collect()
    }

    #[test]
    fn a_tunnel_only_opens_to_the_site_it_was_asked_for() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = listener.local_addr().unwrap();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                thread::spawn(move || {
                    let mut buffer = [0; 1024];
                    if stream.read(&mut buffer).unwrap_or(0) > 0 {
                        let _ = stream.write_all(b"REACHED");
                    }
                });
            }
        });
        let proxy = SiteProxy::with(parse_sites("ok.example").unwrap(), move |_| {
            TcpStream::connect(site).ok()
        })
        .unwrap();
        let send = |bytes: &[u8], pause: bool| {
            let mut stream = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
            stream
                .write_all(b"CONNECT ok.example:443 HTTP/1.1\r\n\r\n")
                .unwrap();
            let (first, last) = bytes.split_at(if pause { 9 } else { 0 });
            stream.write_all(first).unwrap();
            thread::sleep(Duration::from_millis(if pause { 200 } else { 0 }));
            let _ = stream.write_all(last);
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer);
            answer.contains("REACHED")
        };
        let good = hello(&["OK.example"]);
        assert!(send(&records(&good, 255), false));
        assert!(send(&records(&good, 20), true), "in pieces");
        for (what, bytes) in [
            ("another site", records(&hello(&["evil.example"]), 255)),
            ("no name", records(&hello(&[]), 255)),
            (
                "two names",
                records(&hello(&["ok.example", "evil.example"]), 255),
            ),
            ("cut short", records(&good[..60], 255)),
            (
                "empty record",
                [vec![22, 3, 1, 0, 0], records(&good, 255)].concat(),
            ),
            (
                "plain HTTP",
                b"GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_vec(),
            ),
        ] {
            assert!(!send(&bytes, false), "{what}");
        }
        assert_eq!(
            proxy.blocked().into_iter().collect::<Vec<_>>(),
            [("evil.example".to_string(), 1)]
        );
    }

    #[test]
    fn a_service_ends_with_its_box() {
        let proxy = SiteProxy::start(BTreeSet::new()).unwrap();
        let port = proxy.port();
        assert!(ask(port, "GET / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 403"));
        drop(proxy);
        let start = std::time::Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_ok() {
            assert!(start.elapsed() < SOON, "still listening");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn sites_are_names_or_groups() {
        let list = |text: &str| parse_sites(text).unwrap().into_iter().collect::<Vec<_>>();
        assert_eq!(
            list("rust, GitHub.com"),
            ["github.com", "index.crates.io", "static.crates.io"]
        );
        for text in [
            "",
            "localhost",
            "10.0.0.1",
            "a.1",
            "https://a.b",
            "*.a.b",
            "a.b:443",
            "a..b",
            "a b.c",
            "-a.b",
            "::1",
            "a.b\u{1b}[2J",
        ] {
            assert!(parse_sites(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn this_machine_and_private_networks_are_not_public() {
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.100.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.0.1",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd7a:115c:a1e0::1",
            "ff02::1",
            "::ffff:192.168.1.1",
            "::ffff:8.8.8.8",
            "2002:c0a8:101::1",
            "2001:0:1::1",
            "2001:db8::1",
            "64:ff9b::a00:1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "2a00:1450::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
