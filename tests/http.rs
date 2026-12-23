//! `urllib.request` against servers of this test, which also compare what they are sent.

use std::fs;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");

/// The answer to a request for `path`, in pieces that are sent one after the other.
fn answer(path: &str, request: &[u8], port: u16) -> Vec<Vec<u8>> {
    let whole = |status: &str, headers: &str, body: &[u8]| {
        let head = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n", body.len());
        vec![[head.as_bytes(), body].concat()]
    };
    let redirect = |status: &str, target: &str| whole(status, &format!("Location: {target}\r\n"), b"elsewhere");
    match path {
        "/echo" => whole("200 OK", "Content-Type: text/plain\r\n", request),
        "/json" => whole(
            "200 OK",
            "Content-Type: application/json; charset=\"UTF-8\"\r\n",
            "{\"a\": [1, 2.5, \"é\"]}".as_bytes(),
        ),
        "/lines" => whole(
            "200 Fine Here",
            "X-Two: 1\r\nx-two:   2 \r\nContent-Type: Text/HTML;charset=ISO-8859-1\r\n",
            b"one\ntwo\r\n\nlast",
        ),
        "/large" => whole("200 OK", "", &(0..300_000_u32).flat_map(u32::to_le_bytes).collect::<Vec<_>>()),
        "/empty" => vec![b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()],
        "/old" => vec![b"HTTP/1.0 200\r\nServer: old\r\n\r\nuntil the".to_vec(), b" end\nof it".to_vec()],
        "/continue" => {
            vec![b"HTTP/1.1 100 Continue\r\nA: b\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()]
        }
        "/chunks" => [
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n",
            "a;name=value\r\n line\nseco\r\n1\r\nn\r",
            "\n6\r\nd\nlast\r\n0\r\nTrailer: yes\r\n\r\n",
        ]
        .map(|part| part.as_bytes().to_vec())
        .to_vec(),
        "/moved" => redirect("301 Moved Permanently", "/hop?to=caf\u{e9} x"),
        "/hop?to=caf%C3%A9%20x" => redirect("307 Temporary Redirect", &format!("http://127.0.0.1:{port}?end")),
        "/?end" => whole("200 OK", "", request),
        "/see" => redirect("303 See Other", "/echo"),
        "/slow" => Vec::new(),
        "/missing" => whole("404 Not Found", "Content-Type: text/plain\r\n", b"no such page"),
        "/broken" => whole("500 Internal Server Error", "Retry-After: 3\r\n", b""),
        "/unnamed" => whole("503 ", "", b"busy"),
        _ => whole("400 Bad Request", "", path.as_bytes()),
    }
}

/// Reads one request, head and body.
fn read_request(stream: &mut impl Read) -> Vec<u8> {
    let mut reader = BufReader::new(stream);
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        if reader.read_until(b'\n', &mut request).unwrap_or(0) == 0 {
            return Vec::new();
        }
    }
    let head = String::from_utf8_lossy(&request).to_ascii_lowercase();
    let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")?.parse().ok());
    reader.take(length.unwrap_or(0)).read_to_end(&mut request).unwrap();
    request
}

fn serve(stream: &mut (impl Read + Write), port: u16, log: &Mutex<Vec<String>>) {
    let request = read_request(stream);
    let line = String::from_utf8_lossy(&request).into_owned();
    log.lock().unwrap().push(line.clone());
    if let Some(path) = line.split(' ').nth(1) {
        let head = line.starts_with("HEAD");
        let parts = answer(path, &request, port);
        if parts.is_empty() {
            std::thread::sleep(Duration::from_millis(1500));
        }
        for mut part in parts {
            if head {
                let end = part.windows(4).position(|window| window == b"\r\n\r\n").unwrap();
                part.truncate(end.saturating_add(4));
            }
            let _ = stream.write_all(&part);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Servers for each connection, and what they were sent since the last look.
struct Site {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Site {
    fn new(tls: Option<Arc<rustls::ServerConfig>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream: TcpStream = stream.unwrap();
                match &tls {
                    None => serve(&mut stream, port, &log),
                    Some(tls) => {
                        let session = rustls::ServerConnection::new(tls.clone()).unwrap();
                        let mut stream = rustls::StreamOwned::new(session, stream);
                        serve(&mut stream, port, &log);
                        stream.conn.send_close_notify();
                        let _ = stream.flush();
                    }
                }
            }
        });
        Self { port, requests }
    }

    /// Runs a program with the site's address, and returns what it printed and sent.
    fn run(&self, program: &Path, native: bool, certificates: Option<&Path>, scheme: &str) -> (Output, Vec<String>) {
        let mut command = Command::new(if native { BIN } else { "python3" });
        command.env_clear().env("PATH", common::reference_path()).env("HOME", "/");
        if native {
            command.args(["--as", "python3", "--native"]);
        }
        if let Some(file) = certificates {
            command.env("SSL_CERT_FILE", file);
        }
        let output = command.arg(program).arg(format!("{scheme}://127.0.0.1:{}", self.port)).output().unwrap();
        (output, std::mem::take(&mut self.requests.lock().unwrap()))
    }

    /// Fails unless pr-ython does as `CPython` does, and returns whether the program succeeds.
    fn compare(&self, program: &Path, certificates: Option<&Path>, scheme: &str) -> bool {
        let (expected, expected_requests) = self.run(program, false, certificates, scheme);
        let (actual, requests) = self.run(program, true, certificates, scheme);
        assert_eq!(String::from_utf8_lossy(&actual.stderr), String::from_utf8_lossy(&expected.stderr), "{program:?}");
        let (actual_lines, lines) =
            (actual.stdout.split(|byte| *byte == b'\n'), expected.stdout.split(|byte| *byte == b'\n'));
        for (actual, expected) in actual_lines.zip(lines) {
            assert_eq!(String::from_utf8_lossy(actual), String::from_utf8_lossy(expected), "{program:?}");
        }
        assert_eq!(actual.stdout.len(), expected.stdout.len(), "{program:?}");
        assert_eq!(actual.status, expected.status, "{program:?}");
        assert_eq!(requests, expected_requests, "{program:?}");
        expected.status.success()
    }
}

fn programs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/http")
}

#[test]
#[cfg(target_os = "linux")]
fn requests_and_responses_match_cpython() {
    let site = Site::new(None);
    assert!(site.compare(&programs().join("requests.py"), None, "http"));
    for failing in ["unanswered.py", "unreachable.py"] {
        assert!(!site.compare(&programs().join(failing), None, "http"));
    }
}

/// Makes an authority and a certificate of its for this machine, with the command `openssl`.
fn certificates(directory: &Path) -> Option<Arc<rustls::ServerConfig>> {
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let script = "set -e
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj '/CN=Test authority' \\
            -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign -keyout ca.key -out ca.pem
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj '/CN=Test server' \\
            -CA ca.pem -CAkey ca.key -addext basicConstraints=critical,CA:FALSE -addext subjectAltName=IP:127.0.0.1 \\
            -keyout server.key -out server.pem";
    let made = Command::new("sh").args(["-c", script]).current_dir(directory).output().ok()?;
    if !made.status.success() {
        return None;
    }
    let chain = CertificateDer::pem_file_iter(directory.join("server.pem")).unwrap().map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_file(directory.join("server.key")).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap();
    Some(Arc::new(builder.with_no_client_auth().with_single_cert(chain, key).unwrap()))
}

#[test]
#[cfg(target_os = "linux")]
fn secure_connections_match_cpython() {
    let directory = std::env::temp_dir().join(format!("pr-ython-http-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    if let Some(tls) = certificates(&directory) {
        let site = Site::new(Some(tls));
        assert!(site.compare(&programs().join("secure.py"), Some(&directory.join("ca.pem")), "https"));
    } else {
        eprintln!("skipped: no openssl to make certificates with");
    }
    fs::remove_dir_all(directory).unwrap();
}
