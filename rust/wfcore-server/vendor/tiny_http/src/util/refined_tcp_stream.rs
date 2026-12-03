use std::io::Result as IoResult;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr};

use crate::connection::Connection;
use crate::ConnectionPermit;
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
use crate::ssl::SslStream;

pub(crate) enum Stream {
    Http(Connection),
    #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
    Https(SslStream),
}

impl Stream {
    fn try_clone(&self) -> IoResult<Self> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.try_clone().map(Stream::Http),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => Ok(Stream::Https(ssl_stream.clone())),
        }
    }
}

impl From<Connection> for Stream {
    fn from(tcp_stream: Connection) -> Self {
        Stream::Http(tcp_stream)
    }
}

impl Stream {
    fn secure(&self) -> bool {
        match self {
            Stream::Http(_) => false,
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(_) => true,
        }
    }

    fn peer_addr(&mut self) -> IoResult<Option<SocketAddr>> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.peer_addr(),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.peer_addr(),
        }
    }

    fn shutdown(&mut self, how: Shutdown) -> IoResult<()> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.shutdown(how),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.shutdown(how),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.read(buf),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.write(buf),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.write(buf),
        }
    }

    fn flush(&mut self) -> IoResult<()> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.flush(),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.flush(),
        }
    }
}

pub struct RefinedTcpStream {
    stream: Stream,
    deadline: Option<Instant>,
    _permit: Arc<ConnectionPermit>,
    close_read: bool,
    close_write: bool,
}

impl RefinedTcpStream {
    pub(crate) fn new<S>(stream: S, permit: Arc<ConnectionPermit>) -> IoResult<(RefinedTcpStream, RefinedTcpStream)>
    where
        S: Into<Stream>,
    {
        let stream: Stream = stream.into();

        let (read, write) = (stream.try_clone()?, stream);

        let read = RefinedTcpStream {
            stream: read,
            deadline: Some(Instant::now() + Duration::from_secs(10)),
            _permit: permit.clone(),
            close_read: true,
            close_write: false,
        };

        let write = RefinedTcpStream {
            stream: write,
            deadline: None,
            _permit: permit,
            close_read: false,
            close_write: true,
        };

        Ok((read, write))
    }

    pub(crate) fn begin_body(&mut self) {
        self.deadline = Some(Instant::now() + Duration::from_secs(15));
    }

    fn set_remaining(&mut self, read: bool) -> IoResult<()> {
        let now = Instant::now();
        let deadline = self.deadline.get_or_insert_with(|| now + Duration::from_secs(15));
        let timeout = io_timeout(*deadline, now)?;
        match &self.stream {
            Stream::Http(socket) => socket.timeout(read, timeout),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(_) => Err(std::io::ErrorKind::Unsupported.into()),
        }
    }

    /// Returns true if this struct wraps around a secure connection.
    #[inline]
    pub(crate) fn secure(&self) -> bool {
        self.stream.secure()
    }

    pub(crate) fn peer_addr(&mut self) -> IoResult<Option<SocketAddr>> {
        self.stream.peer_addr()
    }
}

impl Drop for RefinedTcpStream {
    fn drop(&mut self) {
        if self.close_read {
            self.stream.shutdown(Shutdown::Read).ok();
        }

        if self.close_write {
            self.stream.shutdown(Shutdown::Write).ok();
        }
    }
}

impl Read for RefinedTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        self.set_remaining(true)?;
        self.stream.read(buf)
    }
}

impl Write for RefinedTcpStream {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        self.set_remaining(false)?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> IoResult<()> {
        self.set_remaining(false)?;
        self.stream.flush()?;
        // A flushed interim 100 response and the final response have separate write windows.
        self.deadline = None;
        Ok(())
    }
}

fn io_timeout(deadline: Instant, now: Instant) -> IoResult<Duration> {
    let remaining = deadline.saturating_duration_since(now);
    if remaining.is_zero() { return Err(std::io::ErrorKind::TimedOut.into()); }
    Ok(remaining.min(Duration::from_secs(5)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_cannot_extend_a_phase() {
        let start = Instant::now();
        for seconds in [10, 15] {
            let end = start + Duration::from_secs(seconds);
            assert_eq!(io_timeout(end, start).unwrap(), Duration::from_secs(5));
            assert_eq!(io_timeout(end, end - Duration::from_millis(50)).unwrap(), Duration::from_millis(50));
            assert_eq!(io_timeout(end, end).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        }
    }
}
