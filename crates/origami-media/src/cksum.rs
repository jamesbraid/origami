use std::io::{self, ErrorKind, Read};

const POLY: u32 = 0x04C1_1DB7;

const TABLE: [u32; 256] = make_table();

const fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 0x8000_0000 != 0 {
                (c << 1) ^ POLY
            } else {
                c << 1
            };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

/// Streaming POSIX.2 `cksum` (CRC-32 with byte length appended).
#[derive(Debug, Clone, Copy, Default)]
pub struct Cksum {
    crc: u32,
    len: u64,
}

impl Cksum {
    pub const fn new() -> Self {
        Self { crc: 0, len: 0 }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        let mut crc = self.crc;
        for &b in bytes {
            crc = (crc << 8) ^ TABLE[(((crc >> 24) as u8) ^ b) as usize];
        }
        self.crc = crc;
        self.len += bytes.len() as u64;
    }

    pub fn finish(self) -> (u32, u64) {
        let mut crc = self.crc;
        let mut n = self.len;
        while n != 0 {
            crc = (crc << 8) ^ TABLE[(((crc >> 24) as u8) ^ (n as u8)) as usize];
            n >>= 8;
        }
        (!crc, self.len)
    }
}

pub fn cksum_bytes(data: &[u8]) -> (u32, u64) {
    let mut hasher = Cksum::new();
    hasher.update(data);
    hasher.finish()
}

pub fn cksum_reader<R: Read>(mut reader: R) -> io::Result<(u32, u64)> {
    let mut hasher = Cksum::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(hasher.finish()),
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::process::{Command, Stdio};

    #[test]
    fn known_posix_vectors() {
        assert_eq!(cksum_bytes(b""), (4_294_967_295, 0));
        assert_eq!(cksum_bytes(b"123456789"), (930_766_865, 9));
        assert_eq!(cksum_bytes(b"hello\n"), (3_015_617_425, 6));
    }

    #[test]
    fn streaming_matches_one_shot() {
        let data: Vec<u8> = (0..150_000u32)
            .map(|i| (i.wrapping_mul(37) ^ (i >> 5)) as u8)
            .collect();
        let expected = cksum_bytes(&data);

        let mut h = Cksum::new();
        for chunk in data.chunks(137) {
            h.update(chunk);
        }
        assert_eq!(h.finish(), expected);
        assert_eq!(cksum_reader(Cursor::new(&data)).unwrap(), expected);
    }

    #[test]
    fn cross_check_host_cksum_if_available() {
        if Command::new("cksum")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }
        let samples: &[&[u8]] = &[
            b"",
            b"hello\n",
            b"123456789",
            b"\x00\xff\x01\xfe\x7f\x80",
        ];
        let mut big = Vec::with_capacity(131_077);
        for i in 0..131_077usize {
            big.push((i.wrapping_mul(131).wrapping_add(17)) as u8);
        }
        for sample in samples.iter().copied().chain(std::iter::once(big.as_slice())) {
            let mut child = Command::new("cksum")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            {
                use std::io::Write;
                child.stdin.as_mut().unwrap().write_all(sample).unwrap();
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            let stdout = String::from_utf8(out.stdout).unwrap();
            let (crc, len) = cksum_bytes(sample);
            assert_eq!(stdout.trim(), format!("{crc} {len}"));
        }
    }
}
