//! Connections to servers: host names, sockets and TLS.
//!
//! The C library's `getaddrinfo` loads shared libraries, which the static Linux builds cannot. So
//! names are looked up here, in `/etc/hosts` and with the DNS servers of `/etc/resolv.conf`.

use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

/// Why there is no answer.
#[derive(Debug)]
pub enum Failure {
    /// An error of the operating system.
    System(io::Error),
    /// A `TimeoutError` with this message.
    Late(&'static str),
    /// A host's name that leads nowhere, with the code and message of `getaddrinfo`.
    Name(i64, &'static str),
    /// Something only `CPython` reports as it does.
    Foreign(&'static str),
}

use Failure::{Foreign, Late, Name, System};

const UNKNOWN: Failure = Name(-2, "Name or service not known");
const NO_ANSWER: Failure = Name(-3, "Temporary failure in name resolution");
const NO_ADDRESS: Failure = Name(-5, "No address associated with hostname");

impl Failure {
    fn new(error: io::Error, late: &'static str) -> Self {
        match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut if error.raw_os_error() != Some(libc::ETIMEDOUT) => {
                Late(late)
            }
            _ if error.raw_os_error().is_some() => System(error),
            _ => Foreign("a broken TLS connection"),
        }
    }
}

// ------------------------------------------------------------------ names

const ADDRESS: u16 = 1;
const ADDRESS_6: u16 = 28;

/// What a DNS server says about a name.
enum Answer {
    Found(Vec<IpAddr>),
    Nameless,
}

const fn split(data: &[u8], at: usize) -> Option<(&[u8], &[u8])> {
    data.split_at_checked(at)
}

fn number(data: &[u8]) -> Option<(u16, &[u8])> {
    let (bytes, rest) = data.split_first_chunk()?;
    Some((u16::from_be_bytes(*bytes), rest))
}

/// The question for the addresses of one kind that a name has.
fn question(id: u16, name: &str, kind: u16) -> Option<Vec<u8>> {
    let mut out = Vec::from(id.to_be_bytes());
    out.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        let length = u8::try_from(label.len()).ok().filter(|length| (1..64).contains(length))?;
        out.push(length);
        out.extend(label.as_bytes());
    }
    out.push(0);
    out.extend(kind.to_be_bytes());
    out.extend([0, 1]);
    Some(out)
}

/// What follows a name in a DNS message.
fn after_name(mut data: &[u8]) -> Option<&[u8]> {
    loop {
        let (length, rest) = data.split_first()?;
        match length {
            0 => return Some(rest),
            // The rest of the name is elsewhere in the message.
            0xc0.. => return rest.get(1..),
            _ => data = rest.get(usize::from(*length)..)?,
        }
    }
}

/// Reads the answer to [`question`], or nothing if it is cut off or an error of the server.
fn answer(message: &[u8]) -> Option<Answer> {
    let (header, mut rest) = split(message, 12)?;
    let [_, _, flags, code, _, questions, answers @ ..] = header else { return None };
    match (flags & 0x82, code & 15) {
        (0x80, 0) => {}
        (0x80, 3) => return Some(Answer::Nameless),
        _ => return None,
    }
    for _ in 0..*questions {
        rest = after_name(rest)?.get(4..)?;
    }
    let mut found = Vec::new();
    for _ in 0..number(answers)?.0 {
        let (kind, after) = number(after_name(rest)?)?;
        let (length, after) = number(after.get(6..)?)?;
        let (data, after) = split(after, length.into())?;
        rest = after;
        match kind {
            ADDRESS => found.push(IpAddr::V4(Ipv4Addr::from(*data.first_chunk::<4>()?))),
            ADDRESS_6 => found.push(IpAddr::V6(Ipv6Addr::from(*data.first_chunk::<16>()?))),
            _ => {}
        }
    }
    Some(Answer::Found(found))
}

/// Asks a server for both kinds of addresses of a name at once.
fn ask(server: IpAddr, name: &str) -> Option<Answer> {
    let any: IpAddr = if server.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((server, 53)).ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let [first, second, ..] = std::hash::RandomState::new().build_hasher().finish().to_be_bytes();
    let ids = [(ADDRESS_6, [first, second]), (ADDRESS, [second, first ^ 0x55])];
    for (kind, id) in ids {
        socket.send(&question(u16::from_be_bytes(id), name, kind)?).ok()?;
    }
    let mut waiting = ids.to_vec();
    let mut found = Vec::new();
    let mut buffer = [0; 4096];
    while !waiting.is_empty() {
        let length = socket.recv(&mut buffer).ok()?;
        let message = buffer.get(..length)?;
        let Some(at) = waiting.iter().position(|(_, id)| message.starts_with(id)) else { continue };
        waiting.remove(at);
        match answer(message)? {
            Answer::Found(more) => found.extend(more),
            Answer::Nameless => return Some(Answer::Nameless),
        }
    }
    Some(Answer::Found(found))
}

/// The addresses that `/etc/hosts` has for a name.
fn listed(name: &str) -> Vec<IpAddr> {
    let hosts = std::fs::read_to_string("/etc/hosts").unwrap_or_default();
    let address = |line: &str| {
        let mut words = line.split('#').next()?.split_ascii_whitespace();
        let address = words.next()?.parse().ok()?;
        words.any(|word| word.eq_ignore_ascii_case(name)).then_some(address)
    };
    hosts.lines().filter_map(address).collect()
}

fn look_up(name: &str) -> Result<Vec<IpAddr>, Failure> {
    if let Ok(address) = name.parse() {
        return Ok(vec![address]);
    }
    let found = listed(name);
    if !found.is_empty() {
        return Ok(found);
    }
    // The C library reads what ends in a number as an old way to write an address.
    let numeric = name.rsplit('.').next().is_some_and(|end| end.starts_with(|first: char| first.is_ascii_digit()));
    // Names without a dot, and those of the local network, are looked up in other ways too.
    if numeric || !name.contains('.') || name.ends_with('.') || name.to_ascii_lowercase().ends_with(".local") {
        return Err(Foreign("the address of this host"));
    }
    let settings = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let values = |key: &str| {
        let values = settings.lines().filter_map(move |line| line.trim().strip_prefix(key));
        values.flat_map(str::split_ascii_whitespace).collect::<Vec<_>>()
    };
    let mut servers: Vec<IpAddr> = values("nameserver").iter().filter_map(|server| server.parse().ok()).collect();
    if servers.is_empty() {
        servers.push(Ipv4Addr::LOCALHOST.into());
    }
    let mut names = vec![name.to_owned()];
    names.extend(values("search").iter().map(|domain| format!("{name}.{domain}")));
    let mut failure = UNKNOWN;
    for name in names {
        let tries = servers.iter().chain(&servers);
        match tries.copied().find_map(|server| ask(server, &name)).ok_or(NO_ANSWER)? {
            Answer::Found(found) if !found.is_empty() => return Ok(found),
            Answer::Found(_) => failure = NO_ADDRESS,
            Answer::Nameless => {}
        }
    }
    Err(failure)
}

/// Whether packets to this IPv6 address leave from one that is as public.
fn reaches(address: Ipv6Addr, port: u16) -> bool {
    let from = || {
        let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((address, port)).ok()?;
        Some(socket.local_addr().ok()?.ip())
    };
    let public = |address: Ipv6Addr| address.segments().first().is_some_and(|start| start & 0xe000 == 0x2000);
    matches!(from(), Some(IpAddr::V6(from)) if public(from) == public(address))
}

// ------------------------------------------------------------------ connections

/// Where a request goes.
#[derive(Debug, Clone, Copy)]
pub struct Server<'a> {
    pub secure: bool,
    pub host: &'a str,
    pub port: u16,
}

#[derive(Debug)]
enum Stream {
    Plain(TcpStream),
    Secure(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buffer),
            // Many servers leave without a word, which CPython does not mind either.
            Self::Secure(stream) => match stream.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                result => result,
            },
        }
    }
}

#[derive(Debug)]
pub struct Connection {
    stream: BufReader<Stream>,
}

/// The certificates that `CPython`'s OpenSSL trusts, in the file or directory where it looks.
fn trusted() -> Result<RootCertStore, Failure> {
    if std::env::var_os("SSL_CERT_DIR").is_some() || std::env::var_os("SSLKEYLOGFILE").is_some() {
        return Err(Foreign("TLS settings in the environment"));
    }
    let file = std::env::var_os("SSL_CERT_FILE").unwrap_or_else(|| "/etc/ssl/cert.pem".into());
    // Where that file does not exist, this one has the same as the directory OpenSSL reads.
    let bundle = std::fs::read(file).or_else(|_| std::fs::read("/etc/ssl/certs/ca-certificates.crt"));
    let bundle = bundle.map_err(|_| Foreign("a system without certificates"))?;
    let mut trusted = RootCertStore::empty();
    trusted.add_parsable_certificates(CertificateDer::pem_slice_iter(&bundle).filter_map(Result::ok));
    Ok(trusted)
}

/// The TLS settings, made on first use.
fn settings() -> Result<Arc<ClientConfig>, Failure> {
    thread_local! {
        static SETTINGS: std::cell::OnceCell<Arc<ClientConfig>> = const { std::cell::OnceCell::new() };
    }
    if let Some(known) = SETTINGS.with(|settings| settings.get().cloned()) {
        return Ok(known);
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
    let builder = builder.map_err(|_| Foreign("TLS"))?;
    let mut settings = builder.with_root_certificates(trusted()?).with_no_client_auth();
    settings.alpn_protocols = vec![b"http/1.1".to_vec()];
    let settings = Arc::new(settings);
    Ok(SETTINGS.with(|known| known.get_or_init(|| settings).clone()))
}

impl Connection {
    /// Connects to a server, trying its addresses in turn.
    pub fn open(server: Server<'_>, timeout: Option<Duration>) -> Result<Self, Failure> {
        let mut addresses = look_up(server.host)?;
        addresses.sort_by_key(|address| match address {
            IpAddr::V6(address) => u8::from(!reaches(*address, server.port)).wrapping_mul(2),
            IpAddr::V4(_) => 1,
        });
        let mut failure = Foreign("a host without an address");
        for address in addresses {
            let address = SocketAddr::new(address, server.port);
            let connected =
                timeout.map_or_else(|| TcpStream::connect(address), |time| TcpStream::connect_timeout(&address, time));
            match connected {
                Ok(stream) => return Self::over(stream, server, timeout),
                Err(error) => failure = Failure::new(error, "timed out"),
            }
        }
        Err(failure)
    }

    fn over(stream: TcpStream, server: Server<'_>, timeout: Option<Duration>) -> Result<Self, Failure> {
        let ready = stream.set_nodelay(true).and_then(|()| stream.set_read_timeout(timeout));
        ready.and_then(|()| stream.set_write_timeout(timeout)).map_err(System)?;
        let stream = if server.secure {
            let name = ServerName::try_from(server.host.to_owned()).map_err(|_| Foreign("this name of a host"))?;
            let session = ClientConnection::new(settings()?, name).map_err(|_| Foreign("TLS"))?;
            let mut stream = StreamOwned::new(session, stream);
            while stream.conn.is_handshaking() {
                stream.conn.complete_io(&mut stream.sock).map_err(|_| Foreign("a server without trusted TLS"))?;
            }
            Stream::Secure(Box::new(stream))
        } else {
            Stream::Plain(stream)
        };
        Ok(Self { stream: BufReader::with_capacity(1 << 14, stream) })
    }

    fn late(&self) -> &'static str {
        match self.stream.get_ref() {
            Stream::Plain(_) => "timed out",
            Stream::Secure(_) => "The read operation timed out",
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), Failure> {
        let sent = match self.stream.get_mut() {
            Stream::Plain(stream) => stream.write_all(data),
            Stream::Secure(stream) => stream.write_all(data).and_then(|()| stream.flush()),
        };
        sent.map_err(|error| Failure::new(error, "timed out"))
    }

    /// Reads this many bytes, or what there is before the server's end.
    pub fn read(&mut self, count: u64) -> Result<Vec<u8>, Failure> {
        // The server names the count, so the buffer grows as the data arrives.
        let mut out = Vec::with_capacity(count.min(1 << 20).try_into().unwrap_or(0));
        let late = self.late();
        self.stream.by_ref().take(count).read_to_end(&mut out).map_err(|error| Failure::new(error, late))?;
        Ok(out)
    }

    /// Reads to the end of a line, which is part of the result, but no more than this.
    pub fn line(&mut self, most: u64) -> Result<Vec<u8>, Failure> {
        let mut out = Vec::new();
        let late = self.late();
        let read = io::BufRead::read_until(&mut self.stream.by_ref().take(most), b'\n', &mut out);
        read.map_err(|error| Failure::new(error, late))?;
        Ok(out)
    }
}
