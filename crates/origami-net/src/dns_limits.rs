use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

pub(crate) const MAX_PACKET: usize = 4096;
pub(crate) const MAX_INFLIGHT: usize = 32;
pub(crate) const MAX_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Admission(AtomicUsize);
pub(crate) struct Permit<'a>(&'a Admission);
impl Admission {
    pub(crate) const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
    pub(crate) fn acquire(&self) -> io::Result<Permit<'_>> {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            if current >= MAX_INFLIGHT {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "too many DNS queries",
                ));
            }
            match self.0.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(Permit(self)),
                Err(next) => current = next,
            }
        }
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0 .0.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) fn validate_request(query: &[u8], timeout: Duration) -> io::Result<()> {
    if !(12..=MAX_PACKET).contains(&query.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "DNS packet size out of range",
        ));
    }
    if timeout.is_zero() || timeout > MAX_TIMEOUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "DNS timeout out of range",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_packet_and_timeout() {
        let query = [0u8; 12];
        assert!(validate_request(&[0u8; 11], Duration::from_secs(1)).is_err());
        assert!(validate_request(&[0u8; MAX_PACKET + 1], Duration::from_secs(1)).is_err());
        assert!(validate_request(&query, Duration::ZERO).is_err());
        assert!(validate_request(&query, MAX_TIMEOUT + Duration::from_millis(1)).is_err());
        assert!(validate_request(&query, Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn limits_inflight_queries_and_releases_capacity() {
        let admission = Admission::new();
        let mut permits = Vec::new();
        for _ in 0..MAX_INFLIGHT {
            permits.push(admission.acquire().unwrap());
        }
        assert_eq!(
            admission.acquire().err().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(permits.pop());
        assert!(admission.acquire().is_ok());
    }
}
