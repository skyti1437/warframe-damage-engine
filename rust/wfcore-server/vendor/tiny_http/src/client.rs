use ascii::AsciiString;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Write};

use crate::common::{HTTPVersion, Method};
use crate::util::RefinedTcpStream;
use crate::{Header, Request, Response, StatusCode};

/// The standalone transport closes the connection after its first final response.
pub struct ClientConnection {
    source: BufReader<RefinedTcpStream>,
    sink: BufWriter<RefinedTcpStream>,
    max_body_length: Option<usize>,
}

#[derive(Debug)]
enum ReadError {
    WrongRequestLine,
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(error: io::Error) -> Self { Self::Io(error) }
}

impl ClientConnection {
    pub fn new(write: RefinedTcpStream, read: RefinedTcpStream, max_body_length: Option<usize>) -> Self {
        Self { source: BufReader::new(read), sink: BufWriter::new(write), max_body_length }
    }

    pub fn read_request(mut self) -> Option<Request> {
        let (method, path, version, headers) = match headers(&mut self.source) {
            Ok(request) if request.2 <= (1, 1) => request,
            result => {
                let status = match result {
                    Err(ReadError::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => 408,
                    Err(ReadError::Io(_)) => return None,
                    Err(ReadError::WrongRequestLine) => 400,
                    Ok(_) => 505,
                };
                let _ = Response::new_empty(StatusCode(status)).raw_print(&mut self.sink, HTTPVersion(1,1), &[], true, None);
                let _ = self.sink.flush();
                return None;
            }
        };
        let skip_body = self.max_body_length.is_some_and(|limit| crate::request::reject_body(&headers, limit));
        let socket = self.source.get_mut();
        socket.begin_body();
        let remote = socket.peer_addr().ok()?;
        if headers.iter().any(|h| h.field.equiv("Expect") && !h.value.as_str().eq_ignore_ascii_case("100-continue")) {
            let _ = Response::new_empty(StatusCode(417)).raw_print(&mut self.sink, version, &[], true, None);
            let _ = self.sink.flush();
            return None;
        }
        crate::request::new_request(socket.secure(), method, path, version, headers, remote,
                                    self.source, self.sink, skip_body).ok()
    }
}

fn line(reader: &mut impl BufRead) -> Result<AsciiString, ReadError> {
    const MAX_LINE: usize = 8192;
    let mut bytes = Vec::new();
    reader.take(MAX_LINE as u64).read_until(b'\n', &mut bytes)?;
    if !bytes.ends_with(b"\r\n") { return Err(ReadError::WrongRequestLine); }
    bytes.truncate(bytes.len() - 2);
    AsciiString::from_ascii(bytes).map_err(|_| ReadError::WrongRequestLine)
}

fn headers(reader: &mut impl BufRead) -> Result<(Method, String, HTTPVersion, Vec<Header>), ReadError> {
    let (method, path, version) = parse_request_line(line(reader)?.as_str())?;
    let mut bytes = 0;
    let mut headers = Vec::new();
    loop {
        let line = line(reader)?;
        bytes += line.len() + 2;
        if bytes > 32 * 1024 { return Err(ReadError::WrongRequestLine); }
        if line.is_empty() { break; }
        if headers.len() >= 64 { return Err(ReadError::WrongRequestLine); }
        headers.push(line.as_str().parse().map_err(|_| ReadError::WrongRequestLine)?);
    }
    Ok((method, path, version, headers))
}


/// Parses a "HTTP/1.1" string.
fn parse_http_version(version: &str) -> Result<HTTPVersion, ReadError> {
    let (major, minor) = match version {
        "HTTP/0.9" => (0, 9),
        "HTTP/1.0" => (1, 0),
        "HTTP/1.1" => (1, 1),
        "HTTP/2.0" => (2, 0),
        "HTTP/3.0" => (3, 0),
        _ => return Err(ReadError::WrongRequestLine),
    };

    Ok(HTTPVersion(major, minor))
}

/// Parses the request line of the request.
/// eg. GET / HTTP/1.1
fn parse_request_line(line: &str) -> Result<(Method, String, HTTPVersion), ReadError> {
    let mut parts = line.split(' ');

    let method = parts.next().and_then(|w| w.parse().ok());
    let path = parts.next().map(ToOwned::to_owned);
    let version = parts.next().and_then(|w| parse_http_version(w).ok());

    method
        .filter(|_| parts.next().is_none())
        .and_then(|method| Some((method, path?, version?)))
        .ok_or(ReadError::WrongRequestLine)
}

#[cfg(test)]
mod test {
    #[test]
    fn bounded_header_parser() {
        let parse = |bytes: Vec<u8>| super::headers(&mut bytes.as_slice());
        let request = |fields: &str| format!("GET / HTTP/1.1\r\n{fields}\r\n").into_bytes();
        assert!(parse(request(&"X: 1\r\n".repeat(64))).is_ok());
        assert!(parse(request(&"X: 1\r\n".repeat(65))).is_err());
        assert!(parse(request(&format!("X: {}\r\n", "a".repeat(8187)))).is_ok());
        assert!(parse(request(&format!("X: {}\r\n", "a".repeat(8188)))).is_err());
        assert!(parse(request(&format!("X: {}\r\n", "a".repeat(4096)).repeat(8))).is_err());
        assert!(parse(format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(8192)).into_bytes()).is_err());
    }

    #[test]
    fn test_parse_request_line() {
        let (method, path, ver) = super::parse_request_line("GET /hello HTTP/1.1").unwrap();

        assert!(method == crate::Method::Get);
        assert!(path == "/hello");
        assert!(ver == crate::common::HTTPVersion(1, 1));

        assert!(super::parse_request_line("GET /hello").is_err());
        assert!(super::parse_request_line("qsd qsd qsd").is_err());
    }
}
