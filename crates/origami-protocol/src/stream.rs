use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

#[cfg(unix)]
pub use std::os::unix::net::UnixStream;
#[cfg(windows)]
pub use uds_windows::UnixStream;

pub enum Stream {
    Tcp(TcpStream),
    #[cfg(any(unix, windows))]
    Unix(UnixStream),
}

impl Stream {
    /// Connect to a Unix socket, giving up after `timeout` if its backlog stays full.
    #[cfg(any(unix, windows))]
    pub fn connect_unix(path: &std::path::Path, timeout: Duration) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let stream = crate::client::connect_nonblocking(path, timeout)?;
            stream.set_nonblocking(false)?;
            Ok(Self::Unix(stream))
        }
        #[cfg(windows)]
        {
            let _ = timeout;
            UnixStream::connect(path).map(Self::Unix)
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        match self {
            Self::Tcp(s) => Ok(Self::Tcp(s.try_clone()?)),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => Ok(Self::Unix(s.try_clone()?)),
        }
    }
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_read_timeout(timeout),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.set_read_timeout(timeout),
        }
    }
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_write_timeout(timeout),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.set_write_timeout(timeout),
        }
    }
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.shutdown(how),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.shutdown(how),
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.read(buf),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            #[cfg(any(unix, windows))]
            Self::Unix(s) => s.flush(),
        }
    }
}
