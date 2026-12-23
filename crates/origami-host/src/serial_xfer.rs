//! Pure-Rust file transfers over a guest serial UART using `stty`,
//! `base64`/`uuencode` (optionally gzipped), and POSIX CRC-32 (`cksum`).

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use origami_machine::Result;
use origami_media::cksum::cksum_bytes;
use origami_protocol::{Client, Request};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const READ_WINDOW: usize = 256 * 1024;
const WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
const PS2: &str = "> ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SerialEncoding {
    Auto,
    Uuencode,
    Base64,
}

impl SerialEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Uuencode => "uuencode",
            Self::Base64 => "base64",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XferResult {
    pub crc: u32,
    pub bytes: u64,
    pub encoding: SerialEncoding,
    pub gzip: bool,
}

/// Minimal byte-stream abstraction over a brokered guest serial line.
pub trait SerialChannel {
    fn head(&mut self) -> Result<u64>;
    fn send(&mut self, data: &str) -> Result<()>;
    fn read_from(&mut self, since: u64, max: usize) -> Result<(String, u64)>;
    fn wait_for(&mut self, pattern: &str, timeout: Duration, since: u64) -> Result<u64>;
}

/// [`SerialChannel`] backed by the runner's HTTP serial endpoints.
pub struct ClientSerialChannel {
    client: Client,
    line: String,
}

impl ClientSerialChannel {
    pub fn new(client: Client, line: impl Into<String>) -> Self {
        Self {
            client,
            line: line.into(),
        }
    }
}

impl SerialChannel for ClientSerialChannel {
    fn head(&mut self) -> Result<u64> {
        let data = self
            .client
            .call_data(&Request::SerialRead {
                line: self.line.clone(),
                since: None,
                max: Some(0),
            })
            .map_err(|e| format!("serial read: {e}"))?;
        data["next"]
            .as_u64()
            .ok_or_else(|| "serial read reply missing next offset".into())
    }

    fn send(&mut self, data: &str) -> Result<()> {
        self.client
            .call_data(&Request::SerialSend {
                line: self.line.clone(),
                data: data.to_owned(),
            })
            .map_err(|e| format!("serial send: {e}"))?;
        Ok(())
    }

    fn read_from(&mut self, since: u64, max: usize) -> Result<(String, u64)> {
        let data = self
            .client
            .call_data(&Request::SerialRead {
                line: self.line.clone(),
                since: Some(since),
                max: Some(max),
            })
            .map_err(|e| format!("serial read: {e}"))?;
        let text = data["data"].as_str().unwrap_or_default().to_owned();
        let next = data["next"].as_u64().unwrap_or(since + text.len() as u64);
        Ok((text, next))
    }

    fn wait_for(&mut self, pattern: &str, timeout: Duration, since: u64) -> Result<u64> {
        let data = self
            .client
            .call_data(&Request::WaitSerial {
                line: self.line.clone(),
                pattern: pattern.to_owned(),
                timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
                since: Some(since),
            })
            .map_err(|e| format!("serial wait for {pattern:?}: {e}"))?;
        data["offset"]
            .as_u64()
            .ok_or_else(|| "serial wait reply missing offset".into())
    }
}

fn next_nonce() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:x}_{:x}", std::process::id(), n)
}

fn validate_remote_path(path: &str, encoding: SerialEncoding) -> Result<()> {
    if path.is_empty() || path.contains('\0') || path.contains('\n') || path.contains('\r') {
        return Err(format!("invalid remote path: {path:?}").into());
    }
    if encoding == SerialEncoding::Uuencode && path.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(
            format!("remote path cannot contain whitespace with uuencode: {path:?}").into(),
        );
    }
    Ok(())
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn split_marker(marker: &str) -> String {
    let mid = marker.len() / 2;
    format!("{}''{}", &marker[..mid], &marker[mid..])
}

fn read_range(ch: &mut impl SerialChannel, start: u64, end_at_least: u64) -> Result<String> {
    let mut out = String::new();
    let mut cursor = start;
    while cursor < end_at_least {
        let (chunk, next) = ch.read_from(cursor, READ_WINDOW)?;
        if chunk.is_empty() && next <= cursor {
            break;
        }
        out.push_str(&chunk);
        cursor = next;
    }
    Ok(out)
}

fn extract_between<'a>(haystack: &'a str, begin: &str, end: &str) -> Result<&'a str> {
    let b = haystack
        .find(begin)
        .ok_or_else(|| format!("missing transfer marker {begin}"))?
        + begin.len();
    let rest = &haystack[b..];
    let e = rest
        .find(end)
        .ok_or_else(|| format!("missing transfer marker {end}"))?;
    Ok(&rest[..e])
}

fn strip_prompt_prefix(line: &str) -> &str {
    let mut s = line.trim();
    loop {
        if let Some(rest) = s.strip_prefix("ORIGAMIsh> ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("ORIGAMIsh>") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("$ ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("# ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("% ") {
            s = rest.trim_start();
        } else {
            return s;
        }
    }
}

fn parse_cksum(text: &str) -> Result<(u32, u64)> {
    for line in text.lines() {
        let trimmed = strip_prompt_prefix(line);
        if trimmed.starts_with("cksum ") || trimmed.starts_with("echo ") {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(crc_s), Some(len_s)) = (parts.next(), parts.next()) {
            if let (Ok(crc), Ok(len)) = (crc_s.parse::<u32>(), len_s.parse::<u64>()) {
                return Ok((crc, len));
            }
        }
    }
    Err(format!("could not parse guest cksum output: {:?}", text.trim()).into())
}

fn send_line_wait(
    ch: &mut impl SerialChannel,
    line: &str,
    marker: &str,
    timeout: Duration,
) -> Result<(u64, u64)> {
    let start = ch.head()?;
    ch.send(line)?;
    ch.send("\n")?;
    let end = ch.wait_for(marker, timeout, start)?;
    Ok((start, end))
}

/// Whether the output passed `prev` in time.
fn wait_head_advance(ch: &mut impl SerialChannel, prev: u64, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if let Ok(h) = ch.head() {
            if h > prev {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn mkdir_parent_line(remote_path: &str) -> Option<String> {
    let parent = Path::new(remote_path).parent()?.to_str()?;
    if parent.is_empty() || parent == "/" || parent == "." {
        return None;
    }
    Some(format!("mkdir -p {} 2>/dev/null\n", shell_quote(parent)))
}

/// Run `f` inside a child SVR4 `/bin/sh` so caller shells like root's `/bin/csh` stay untouched.
fn with_subshell<C: SerialChannel, T>(
    ch: &mut C,
    f: impl FnOnce(&mut C) -> Result<T>,
) -> Result<T> {
    let id = next_nonce();
    let enter = format!("__ORIGAMI_SH_{id}__");
    ch.send("/bin/sh\n")?;
    send_line_wait(
        ch,
        &format!("echo {}", split_marker(&enter)),
        &enter,
        Duration::from_secs(10),
    )?;
    let res = f(ch);
    let leave = format!("__ORIGAMI_SHX_{id}__");
    let _ = ch.send("exit\n");
    let _ = send_line_wait(
        ch,
        &format!("echo {}", split_marker(&leave)),
        &leave,
        Duration::from_secs(5),
    );
    res
}

fn probe_encoding(ch: &mut impl SerialChannel) -> Result<SerialEncoding> {
    let id = next_nonce();
    let beg = format!("__ORIGAMI_EB_{id}__");
    let end = format!("__ORIGAMI_EE_{id}__");
    let (start, _) = send_line_wait(
        ch,
        &format!("echo {}", split_marker(&beg)),
        &beg,
        Duration::from_secs(10),
    )?;
    // One line: the echo of a second one can land inside the probe's answer.
    let (_, end_off) = send_line_wait(
        ch,
        &format!(
            "(echo YQ== | base64 -d >/dev/null 2>&1 && echo B64) || echo UU; echo {}",
            split_marker(&end)
        ),
        &end,
        Duration::from_secs(15),
    )?;
    let output = read_range(ch, start, end_off + end.len() as u64)?;
    let body = extract_between(&output, &beg, &end)?;
    if body.lines().any(|l| strip_prompt_prefix(l) == "B64") {
        Ok(SerialEncoding::Base64)
    } else if body.lines().any(|l| strip_prompt_prefix(l) == "UU") {
        Ok(SerialEncoding::Uuencode)
    } else {
        Err(format!("unexpected encoding probe reply: {:?}", body.trim()).into())
    }
}

fn resolve_encoding(
    ch: &mut impl SerialChannel,
    requested: SerialEncoding,
) -> Result<SerialEncoding> {
    match requested {
        SerialEncoding::Auto => probe_encoding(ch),
        other => Ok(other),
    }
}

/// Send the lines of a heredoc one by one, waiting for the [`PS2`] that shows the
/// shell has read each. IRIX can stop reading its console for good when input
/// runs ahead of the shell.
fn send_lines(ch: &mut impl SerialChannel, payload: &str) -> Result<()> {
    for line in payload.split_inclusive('\n') {
        let before = ch.head()?;
        ch.send(line)?;
        let prompt = before + PS2.len() as u64 - 1;
        if line.ends_with('\n') && !wait_head_advance(ch, prompt, PROMPT_TIMEOUT) {
            return Err("the guest's shell stopped reading the upload".into());
        }
    }
    Ok(())
}

fn gzip_compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)?;
    Ok(enc.finish()?)
}

fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut dec = GzDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)?;
    Ok(out)
}

pub fn put_file(
    ch: &mut impl SerialChannel,
    local_path: &Path,
    remote_path: &str,
    encoding: SerialEncoding,
    gzip: bool,
) -> Result<XferResult> {
    let data = std::fs::read(local_path)?;
    put_bytes(ch, &data, remote_path, encoding, gzip)
}

pub fn put_bytes(
    ch: &mut impl SerialChannel,
    data: &[u8],
    remote_path: &str,
    requested: SerialEncoding,
    gzip: bool,
) -> Result<XferResult> {
    with_subshell(ch, |ch| {
        put_bytes_inner(ch, data, remote_path, requested, gzip)
    })
}

fn put_bytes_inner(
    ch: &mut impl SerialChannel,
    data: &[u8],
    remote_path: &str,
    requested: SerialEncoding,
    gzip: bool,
) -> Result<XferResult> {
    let encoding = resolve_encoding(ch, requested)?;
    validate_remote_path(remote_path, encoding)?;
    let (expected_crc, expected_len) = cksum_bytes(data);

    let wire = if gzip {
        gzip_compress(data)?
    } else {
        data.to_vec()
    };

    let id = next_nonce();
    let stty_ack = format!("__ORIGAMI_ST_{id}__");
    let rs_ack = format!("__ORIGAMI_RS_{id}__");
    let eof = format!("__ORIGAMI_EOF_{id}__");
    let ckb = format!("__ORIGAMI_CKB_{id}__");
    let cke = format!("__ORIGAMI_CKE_{id}__");
    let quoted = shell_quote(remote_path);

    let (cmd_line, gz_path, encoded) = match (encoding, gzip) {
        (SerialEncoding::Base64, false) => (
            format!("base64 -d <<'{eof}' > {quoted}\n"),
            None,
            encode_base64(&wire),
        ),
        (SerialEncoding::Base64, true) => (
            format!("base64 -d <<'{eof}' | gzip -d > {quoted}\n"),
            None,
            encode_base64(&wire),
        ),
        (SerialEncoding::Uuencode, false) => (
            format!("uudecode <<'{eof}'\n"),
            None,
            encode_uu(&wire, remote_path),
        ),
        (SerialEncoding::Uuencode, true) => {
            let gz = format!("{remote_path}.gz");
            let enc = encode_uu(&wire, &gz);
            (format!("uudecode <<'{eof}'\n"), Some(gz), enc)
        }
        (SerialEncoding::Auto, _) => unreachable!("encoding already resolved"),
    };

    if let Some(mkdir_line) = mkdir_parent_line(remote_path) {
        ch.send(&mkdir_line)?;
    }

    // Keep icanon on (encoded lines are <= 65B, well under MAX_CANON=256) to avoid SVR4 raw-mode drops.
    let stty_cmd = format!(
        "_ostty=`stty -g 2>/dev/null`; stty -echo 2>/dev/null; PS2='{PS2}'; echo {}\n",
        split_marker(&stty_ack)
    );
    let stty_start = ch.head()?;
    ch.send(&stty_cmd)?;
    ch.wait_for(&stty_ack, Duration::from_secs(10), stty_start)?;

    let restore_cmd =
        "[ -n \"$_ostty\" ] && stty \"$_ostty\" 2>/dev/null || stty echo icanon 2>/dev/null\n";
    let restore_wait_cmd = format!(
        "[ -n \"$_ostty\" ] && stty \"$_ostty\" 2>/dev/null || stty echo icanon 2>/dev/null; echo {}",
        split_marker(&rs_ack)
    );
    let eof_line = if encoded.ends_with('\n') {
        format!("{eof}\n")
    } else {
        format!("\n{eof}\n")
    };
    let timeout = WAIT_TIMEOUT + Duration::from_millis((encoded.len() as u64) / 8);
    let mut eof_sent = false;
    let mut restored = false;

    let res = (|| -> Result<XferResult> {
        ch.send(&cmd_line)?;
        send_lines(ch, &encoded)?;
        let eof_head = ch.head()?;
        ch.send(&eof_line)?;
        eof_sent = true;
        // Let SVR4 /bin/sh close the heredoc before sending stty so typeahead is not discarded.
        wait_head_advance(ch, eof_head, Duration::from_secs(5));

        let _ = send_line_wait(ch, &restore_wait_cmd, &rs_ack, Duration::from_secs(10))?;
        restored = true;

        if let Some(gz) = &gz_path {
            let gz_quoted = shell_quote(gz);
            ch.send(&format!("gzip -dc {gz_quoted} > {quoted}\n"))?;
            ch.send(&format!("rm -f {gz_quoted}\n"))?;
        }

        let ckb_start = ch.head()?;
        ch.send(&format!("echo {}\n", split_marker(&ckb)))?;
        let ckb_off = ch.wait_for(&ckb, timeout, ckb_start)?;
        // One line: the echo of a second one can land inside cksum's answer.
        ch.send(&format!("cksum {quoted}; echo {}\n", split_marker(&cke)))?;
        let cke_off = ch.wait_for(&cke, timeout, ckb_off)?;
        // Read from ckb_start because broker wait_for returns the offset past the matched marker.
        let output = read_range(ch, ckb_start, cke_off + cke.len() as u64)?;
        let cksum_block = extract_between(&output, &ckb, &cke)?;
        let (remote_crc, remote_len) = parse_cksum(cksum_block)?;
        if (remote_crc, remote_len) != (expected_crc, expected_len) {
            return Err(format!(
                "checksum mismatch after serial put to {remote_path}: expected {expected_crc} {expected_len}, guest reported {remote_crc} {remote_len}"
            )
            .into());
        }
        Ok(XferResult {
            crc: expected_crc,
            bytes: expected_len,
            encoding,
            gzip,
        })
    })();

    if !restored {
        if !eof_sent {
            let _ = ch.send(&eof_line);
        }
        let _ = ch.send(restore_cmd);
    }
    res
}

pub fn get_file(
    ch: &mut impl SerialChannel,
    remote_path: &str,
    local_path: &Path,
    encoding: SerialEncoding,
    gzip: bool,
) -> Result<XferResult> {
    let (bytes, result) = get_bytes(ch, remote_path, encoding, gzip)?;
    if let Some(parent) = local_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(local_path, &bytes)?;
    Ok(result)
}

pub fn get_bytes(
    ch: &mut impl SerialChannel,
    remote_path: &str,
    requested: SerialEncoding,
    gzip: bool,
) -> Result<(Vec<u8>, XferResult)> {
    with_subshell(ch, |ch| get_bytes_inner(ch, remote_path, requested, gzip))
}

fn get_bytes_inner(
    ch: &mut impl SerialChannel,
    remote_path: &str,
    requested: SerialEncoding,
    gzip: bool,
) -> Result<(Vec<u8>, XferResult)> {
    let encoding = resolve_encoding(ch, requested)?;
    validate_remote_path(remote_path, encoding)?;

    let id = next_nonce();
    let stty_ack = format!("__ORIGAMI_ST_{id}__");
    let rs_ack = format!("__ORIGAMI_RS_{id}__");
    let beg = format!("__ORIGAMI_BEG_{id}__");
    let end = format!("__ORIGAMI_END_{id}__");
    let ckb = format!("__ORIGAMI_CKB_{id}__");
    let cke = format!("__ORIGAMI_CKE_{id}__");
    let quoted = shell_quote(remote_path);

    let encode_cmd = match (encoding, gzip) {
        (SerialEncoding::Base64, false) => format!("base64 {quoted}"),
        (SerialEncoding::Base64, true) => format!("gzip -c {quoted} | base64"),
        (SerialEncoding::Uuencode, false) => format!("uuencode {quoted} origami.bin"),
        (SerialEncoding::Uuencode, true) => format!("gzip -c {quoted} | uuencode origami.bin"),
        (SerialEncoding::Auto, _) => unreachable!("encoding already resolved"),
    };

    // Suppress echo so echoed command lines never pollute base64/uuencode payloads.
    let stty_cmd = format!(
        "_ostty=`stty -g 2>/dev/null`; stty -echo 2>/dev/null; echo {}\n",
        split_marker(&stty_ack)
    );
    let stty_start = ch.head()?;
    ch.send(&stty_cmd)?;
    ch.wait_for(&stty_ack, Duration::from_secs(10), stty_start)?;
    let restore_cmd =
        "[ -n \"$_ostty\" ] && stty \"$_ostty\" 2>/dev/null || stty echo icanon 2>/dev/null\n";
    let restore_wait_cmd = format!(
        "[ -n \"$_ostty\" ] && stty \"$_ostty\" 2>/dev/null || stty echo icanon 2>/dev/null; echo {}",
        split_marker(&rs_ack)
    );
    let mut restored = false;

    let res = (|| -> Result<(Vec<u8>, XferResult)> {
        // Emit each command on its own short line to stay well under IRIX MAX_CANON=256.
        let (beg_start, _) = send_line_wait(
            ch,
            &format!("echo {}", split_marker(&beg)),
            &beg,
            WAIT_TIMEOUT,
        )?;
        ch.send(&format!("{encode_cmd}\n"))?;
        let (_, end_off) = send_line_wait(
            ch,
            &format!("echo {}", split_marker(&end)),
            &end,
            WAIT_TIMEOUT,
        )?;
        let (ckb_start, _) = send_line_wait(
            ch,
            &format!("echo {}", split_marker(&ckb)),
            &ckb,
            WAIT_TIMEOUT,
        )?;
        ch.send(&format!("cksum {quoted}\n"))?;
        let (_, cke_off) = send_line_wait(
            ch,
            &format!("echo {}", split_marker(&cke)),
            &cke,
            WAIT_TIMEOUT,
        )?;

        let payload_out = read_range(ch, beg_start, end_off + end.len() as u64)?;
        let cksum_out = read_range(ch, ckb_start, cke_off + cke.len() as u64)?;
        let payload_block = extract_between(&payload_out, &beg, &end)?;
        let cksum_block = extract_between(&cksum_out, &ckb, &cke)?;
        let (remote_crc, remote_len) = parse_cksum(cksum_block)?;

        let wire = match encoding {
            SerialEncoding::Base64 => {
                let cleaned: String = payload_block
                    .lines()
                    .map(strip_prompt_prefix)
                    .collect::<Vec<_>>()
                    .join("\n");
                decode_base64(&cleaned)?
            }
            SerialEncoding::Uuencode => decode_uu(payload_block)?,
            SerialEncoding::Auto => unreachable!("encoding already resolved"),
        };
        let decoded = if gzip { gzip_decompress(&wire)? } else { wire };

        let (local_crc, local_len) = cksum_bytes(&decoded);
        if (local_crc, local_len) != (remote_crc, remote_len) {
            return Err(format!(
                "checksum mismatch after serial get from {remote_path}: guest reported {remote_crc} {remote_len}, decoded {local_crc} {local_len}"
            )
            .into());
        }
        let _ = send_line_wait(ch, &restore_wait_cmd, &rs_ack, Duration::from_secs(10));
        restored = true;
        Ok((
            decoded,
            XferResult {
                crc: local_crc,
                bytes: local_len,
                encoding,
                gzip,
            },
        ))
    })();

    if !restored {
        let _ = ch.send(restore_cmd);
    }
    res
}

const B64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64(data: &[u8]) -> String {
    let mut raw = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        raw.push(B64_ALPHA[((n >> 18) & 0x3f) as usize]);
        raw.push(B64_ALPHA[((n >> 12) & 0x3f) as usize]);
        raw.push(if chunk.len() > 1 {
            B64_ALPHA[((n >> 6) & 0x3f) as usize]
        } else {
            b'='
        });
        raw.push(if chunk.len() > 2 {
            B64_ALPHA[(n & 0x3f) as usize]
        } else {
            b'='
        });
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 64 + 1);
    for line in raw.chunks(64) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push('\n');
    }
    out
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else if pad > 0 {
                return Err("unexpected data after base64 padding".into());
            } else {
                vals[i] = b64_val(b).ok_or_else(|| format!("invalid base64 byte {b:#04x}"))?;
            }
        }
        let n = (u32::from(vals[0]) << 18)
            | (u32::from(vals[1]) << 12)
            | (u32::from(vals[2]) << 6)
            | u32::from(vals[3]);
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn uu_enc_char(v: u8) -> char {
    let v = v & 0x3f;
    // Emit backtick for zero so trailing spaces are never stripped on serial links.
    if v == 0 {
        '`'
    } else {
        (v + 32) as char
    }
}

fn uu_dec_val(b: u8) -> Result<u8> {
    if b == b'`' || b == b' ' {
        Ok(0)
    } else if (33..=95).contains(&b) {
        Ok(b - 32)
    } else {
        Err(format!("invalid uuencode byte {b:#04x}").into())
    }
}

pub fn encode_uu(data: &[u8], remote_name: &str) -> String {
    let mut out = format!("begin 644 {remote_name}\n");
    for line in data.chunks(45) {
        out.push(uu_enc_char(line.len() as u8));
        for group in line.chunks(3) {
            let b0 = group[0];
            let b1 = *group.get(1).unwrap_or(&0);
            let b2 = *group.get(2).unwrap_or(&0);
            out.push(uu_enc_char(b0 >> 2));
            out.push(uu_enc_char(((b0 & 0x03) << 4) | (b1 >> 4)));
            out.push(uu_enc_char(((b1 & 0x0f) << 2) | (b2 >> 6)));
            out.push(uu_enc_char(b2 & 0x3f));
        }
        out.push('\n');
    }
    out.push_str("`\nend\n");
    out
}

pub fn decode_uu(input: &str) -> Result<Vec<u8>> {
    let mut started = false;
    let mut finished = false;
    let mut out = Vec::new();
    for raw_line in input.lines() {
        let line = raw_line.trim_end_matches('\r');
        if !started {
            if strip_prompt_prefix(line).starts_with("begin ") {
                started = true;
            }
            continue;
        }
        if line == "end" {
            finished = true;
            break;
        }
        if line.is_empty() {
            continue;
        }
        let bytes = line.as_bytes();
        let line_len = uu_dec_val(bytes[0])? as usize;
        if line_len == 0 {
            continue;
        }
        let needed_groups = line_len.div_ceil(3);
        let needed_chars = 1 + needed_groups * 4;
        if bytes.len() < needed_chars {
            return Err("truncated uuencode line".into());
        }
        let mut emitted = 0usize;
        for g in 0..needed_groups {
            let i = 1 + g * 4;
            let c0 = uu_dec_val(bytes[i])?;
            let c1 = uu_dec_val(bytes[i + 1])?;
            let c2 = uu_dec_val(bytes[i + 2])?;
            let c3 = uu_dec_val(bytes[i + 3])?;
            let b0 = (c0 << 2) | (c1 >> 4);
            let b1 = (c1 << 4) | (c2 >> 2);
            let b2 = (c2 << 6) | c3;
            for b in [b0, b1, b2] {
                if emitted < line_len {
                    out.push(b);
                    emitted += 1;
                }
            }
        }
    }
    if !started || !finished {
        return Err("missing uuencode begin/end envelope".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeShell {
        has_base64: bool,
        files: HashMap<String, Vec<u8>>,
        buf: String,
        pending_input: String,
        heredoc: Option<(String, String, String)>,
        corrupt_next_cksum: bool,
        stty_disabled: bool,
        max_line_len: usize,
        max_unread: usize,
    }

    impl FakeShell {
        fn new(has_base64: bool) -> Self {
            Self {
                has_base64,
                files: HashMap::new(),
                buf: String::new(),
                pending_input: String::new(),
                heredoc: None,
                corrupt_next_cksum: false,
                stty_disabled: false,
                max_line_len: 0,
                max_unread: 0,
            }
        }

        fn emit(&mut self, s: &str) {
            self.buf.push_str(s);
        }

        fn handle_command_buffer(&mut self) {
            while let Some(pos) = self.pending_input.find('\n') {
                let line = self.pending_input[..pos].trim_end_matches('\r').to_owned();
                self.pending_input.drain(..=pos);
                if line.len() > self.max_line_len {
                    self.max_line_len = line.len();
                }

                if let Some((eof, cmd_line, mut payload)) = self.heredoc.take() {
                    if line == eof {
                        if cmd_line.starts_with("base64 -d") {
                            let wire = decode_base64(&payload).unwrap();
                            let raw = if cmd_line.contains("gzip -d") {
                                gzip_decompress(&wire).unwrap()
                            } else {
                                wire
                            };
                            let target = extract_redirect_target(&cmd_line);
                            self.files.insert(target, raw);
                        } else if cmd_line.starts_with("uudecode") {
                            let begin_line =
                                payload.lines().find(|l| l.starts_with("begin ")).unwrap();
                            let uu_target =
                                begin_line.split_whitespace().nth(2).unwrap().to_owned();
                            let wire = decode_uu(&payload).unwrap();
                            self.files.insert(uu_target, wire);
                        }
                        self.emit("$ ");
                    } else {
                        payload.push_str(&line);
                        payload.push('\n');
                        self.emit(PS2);
                        self.heredoc = Some((eof, cmd_line, payload));
                    }
                    continue;
                }

                // Echo with split quotes preserved when tty echo is on.
                if !self.stty_disabled {
                    self.emit(&format!("{line}\n"));
                }

                if line.contains("stty -echo") {
                    self.stty_disabled = true;
                    if let Some(m) = try_extract_echo_marker(&line, "__ORIGAMI_ST_") {
                        self.emit(&format!("{m}\n"));
                    }
                } else if line.contains("stty echo") {
                    self.stty_disabled = false;
                    if let Some(m) = try_extract_echo_marker(&line, "__ORIGAMI_RS_") {
                        self.emit(&format!("{m}\n"));
                    }
                } else if line == "/bin/sh" {
                    self.emit("$ ");
                } else if line == "exit" {
                    self.emit("# ");
                } else if line.starts_with("mkdir -p ") {
                    self.emit("$ ");
                } else if line.starts_with("base64 -d <<'") || line.starts_with("uudecode <<'") {
                    let after = line.split("<<'").nth(1).unwrap();
                    let eof = after.split('\'').next().unwrap().to_owned();
                    self.heredoc = Some((eof, line, String::new()));
                } else if line.starts_with("gzip -dc '") {
                    let gz_path = line.split('\'').nth(1).unwrap().to_owned();
                    let target = extract_redirect_target(&line);
                    let wire = self.files.get(&gz_path).unwrap().clone();
                    let raw = gzip_decompress(&wire).unwrap();
                    self.files.insert(target, raw);
                } else if line.starts_with("rm -f '") {
                    let gz_path = line.split('\'').nth(1).unwrap().to_owned();
                    self.files.remove(&gz_path);
                } else if line.contains("echo B64") {
                    self.emit(if self.has_base64 { "B64\n" } else { "UU\n" });
                    if let Some(m) = try_extract_echo_marker(&line, "__ORIGAMI_EE_") {
                        self.emit(&format!("{m}\n"));
                    }
                } else if line.starts_with("gzip -c '") {
                    let target = line.split('\'').nth(1).unwrap();
                    let raw = self.files.get(target).unwrap();
                    let wire = gzip_compress(raw).unwrap();
                    let encoded = if line.contains("base64") {
                        encode_base64(&wire)
                    } else {
                        encode_uu(&wire, "origami.bin")
                    };
                    self.emit(&encoded);
                } else if line.starts_with("base64 '") {
                    let target = line.split('\'').nth(1).unwrap();
                    let raw = self.files.get(target).unwrap();
                    self.emit(&encode_base64(raw));
                } else if line.starts_with("uuencode '") {
                    let target = line.split('\'').nth(1).unwrap();
                    let raw = self.files.get(target).unwrap();
                    self.emit(&encode_uu(raw, "origami.bin"));
                } else if line.starts_with("cksum '") {
                    let target = line.split('\'').nth(1).unwrap();
                    let (mut crc, len) = cksum_bytes(self.files.get(target).unwrap());
                    if self.corrupt_next_cksum {
                        crc ^= 0xDEAD;
                        self.corrupt_next_cksum = false;
                    }
                    self.emit(&format!("{crc} {len} {target}\n"));
                    if let Some(m) = try_extract_echo_marker(&line, "__ORIGAMI_") {
                        self.emit(&format!("{m}\n"));
                    }
                } else if let Some(m) = try_extract_echo_marker(&line, "__ORIGAMI_") {
                    self.emit(&format!("{m}\n"));
                }
            }
        }
    }

    fn try_extract_echo_marker(cmd: &str, prefix: &str) -> Option<String> {
        let stripped = cmd.replace("''", "");
        let start = stripped.find(prefix)?;
        let rest = &stripped[start..];
        let end = rest
            .find(';')
            .or_else(|| rest.find('\n'))
            .unwrap_or(rest.len());
        Some(rest[..end].trim().to_owned())
    }

    fn extract_redirect_target(cmd: &str) -> String {
        let after = cmd.split("> '").nth(1).unwrap();
        let end = after.find('\'').unwrap();
        after[..end].to_owned()
    }

    impl SerialChannel for FakeShell {
        fn head(&mut self) -> Result<u64> {
            Ok(self.buf.len() as u64)
        }

        fn send(&mut self, data: &str) -> Result<()> {
            self.max_unread = self.max_unread.max(data.len());
            self.pending_input.push_str(data);
            self.handle_command_buffer();
            Ok(())
        }

        fn read_from(&mut self, since: u64, max: usize) -> Result<(String, u64)> {
            let s = (since as usize).min(self.buf.len());
            let e = (s + max).min(self.buf.len());
            Ok((self.buf[s..e].to_owned(), e as u64))
        }

        fn wait_for(&mut self, pattern: &str, _timeout: Duration, since: u64) -> Result<u64> {
            let s = (since as usize).min(self.buf.len());
            self.buf[s..]
                .find(pattern)
                .map(|rel| (s + rel) as u64)
                .ok_or_else(|| format!("pattern {pattern:?} not found").into())
        }
    }

    #[test]
    fn parse_cksum_and_prompt_stripping_handle_inherited_ps1() {
        let sample = "cksum '/tmp/.origami-1.sh'\r\necho __ORIGAMI_CK''E_1__\r\nORIGAMIsh> 2685635302 400 /tmp/.origami-1.sh\r\nORIGAMIsh>";
        assert_eq!(parse_cksum(sample).unwrap(), (2685635302, 400));
        assert_eq!(strip_prompt_prefix("ORIGAMIsh> UU\r"), "UU");
        assert_eq!(strip_prompt_prefix("$ B64"), "B64");
        let uu = format!("ORIGAMIsh> {}", encode_uu(b"hello", "x"));
        assert_eq!(decode_uu(&uu).unwrap(), b"hello");
    }

    #[test]
    fn base64_and_uuencode_round_trips() {
        let samples: &[&[u8]] = &[b"", b"a", b"ab", b"abc", b"hello\n\x00\xffworld"];
        for &sample in samples {
            assert_eq!(decode_base64(&encode_base64(sample)).unwrap(), sample);
            assert_eq!(decode_uu(&encode_uu(sample, "test.bin")).unwrap(), sample);
        }
        // Space-zero uuencode variant emitted by some BSD/SVR4 tools.
        let space_uu = encode_uu(b"A\0B\0C\0", "x").replace('`', " ");
        assert_eq!(decode_uu(&space_uu).unwrap(), b"A\0B\0C\0");
    }

    #[test]
    fn serial_put_get_round_trip_base64_and_uuencode_and_gzip() {
        let big: Vec<u8> = (0..70_000usize)
            .map(|i| (i.wrapping_mul(31) ^ (i >> 4)) as u8)
            .collect();
        let (want_crc, want_len) = cksum_bytes(&big);

        for (has_b64, enc, gz) in [
            (true, SerialEncoding::Auto, false),
            (true, SerialEncoding::Base64, true),
            (false, SerialEncoding::Auto, false),
            (false, SerialEncoding::Uuencode, true),
        ] {
            let mut sh = FakeShell::new(has_b64);
            let put = put_bytes(&mut sh, &big, "/tmp_guest/blob.bin", enc, gz).unwrap();
            assert_eq!((put.crc, put.bytes), (want_crc, want_len));
            assert!(!sh.stty_disabled, "tty should be restored after put");
            assert_eq!(sh.files["/tmp_guest/blob.bin"], big);

            let (got, get) = get_bytes(&mut sh, "/tmp_guest/blob.bin", enc, gz).unwrap();
            assert_eq!(got, big);
            assert_eq!((get.crc, get.bytes), (want_crc, want_len));
            assert!(
                sh.max_line_len < 200,
                "serial_xfer sent a line of {} bytes (must be < 200)",
                sh.max_line_len
            );
            assert!(sh.max_unread <= 256, "sent {} at once", sh.max_unread);
        }
    }

    #[test]
    fn serial_put_and_get_reject_checksum_mismatch() {
        let payload = b"integrity check payload\n";
        let mut sh = FakeShell::new(true);
        sh.corrupt_next_cksum = true;
        let err = put_bytes(&mut sh, payload, "/a/b", SerialEncoding::Base64, false).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(
            !sh.stty_disabled,
            "tty must be restored after checksum mismatch"
        );

        sh.corrupt_next_cksum = true;
        let err = get_bytes(&mut sh, "/a/b", SerialEncoding::Base64, false).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
    }

    #[test]
    fn an_upload_waits_for_the_shell_to_read_each_line() {
        /// Reads what it was sent only when the sender looks at the output again.
        struct SlowShell {
            head: u64,
            unread: usize,
            most_unread: usize,
        }
        impl SerialChannel for SlowShell {
            fn head(&mut self) -> Result<u64> {
                let lines = self.unread.min(1);
                self.unread -= lines;
                self.head += (lines * PS2.len()) as u64;
                Ok(self.head)
            }
            fn send(&mut self, data: &str) -> Result<()> {
                self.unread += data.matches('\n').count();
                self.most_unread = self.most_unread.max(self.unread);
                Ok(())
            }
            fn read_from(&mut self, _: u64, _: usize) -> Result<(String, u64)> {
                unreachable!()
            }
            fn wait_for(&mut self, _: &str, _: Duration, _: u64) -> Result<u64> {
                unreachable!()
            }
        }
        let mut sh = SlowShell {
            head: 0,
            unread: 0,
            most_unread: 0,
        };
        send_lines(&mut sh, &encode_base64(&[7; 5000])).unwrap();
        assert!(sh.most_unread <= 1, "{}", sh.most_unread);
    }

    #[test]
    fn the_encoding_probe_survives_type_ahead_echo() {
        /// Runs the probe only once the sender waits, echoing any line typed
        /// behind it into the output first.
        struct TypeAhead {
            sh: FakeShell,
            held: String,
        }
        impl SerialChannel for TypeAhead {
            fn head(&mut self) -> Result<u64> {
                self.sh.head()
            }
            fn send(&mut self, data: &str) -> Result<()> {
                if self.held.is_empty() && !data.contains("echo B64") {
                    return self.sh.send(data);
                }
                self.held.push_str(data);
                Ok(())
            }
            fn read_from(&mut self, since: u64, max: usize) -> Result<(String, u64)> {
                self.sh.read_from(since, max)
            }
            fn wait_for(&mut self, pattern: &str, t: Duration, since: u64) -> Result<u64> {
                let held = std::mem::take(&mut self.held);
                if let Some((_, next)) = held.split_once('\n') {
                    // The tty's echo stands in for the shell's here.
                    self.sh.stty_disabled = true;
                    self.sh.buf.extend(next.chars().next());
                }
                self.sh.send(&held)?;
                self.sh.wait_for(pattern, t, since)
            }
        }
        let mut sh = TypeAhead {
            sh: FakeShell::new(true),
            held: String::new(),
        };
        assert_eq!(probe_encoding(&mut sh).unwrap(), SerialEncoding::Base64);
    }

    #[test]
    fn serial_put_restores_stty_on_send_error() {
        struct FailAfterStty {
            buf: String,
            sent: Vec<String>,
            fail_next: bool,
            restored: bool,
        }
        impl SerialChannel for FailAfterStty {
            fn head(&mut self) -> Result<u64> {
                Ok(self.buf.len() as u64)
            }
            fn send(&mut self, data: &str) -> Result<()> {
                self.sent.push(data.to_owned());
                if data.contains("stty -echo") {
                    let stripped = data.replace("''", "");
                    let s = stripped.find("__ORIGAMI_ST_").unwrap();
                    let m = stripped[s..].trim();
                    self.buf.push_str(&format!("{m}\n"));
                    self.fail_next = true;
                    return Ok(());
                }
                if data == "/bin/sh\n" || data == "exit\n" || data.starts_with("mkdir -p ") {
                    self.buf.push_str("$ ");
                    return Ok(());
                }
                let stripped = data.replace("''", "");
                if stripped.contains("__ORIGAMI_SH") {
                    if let Some(s) = stripped.find("__ORIGAMI_SH") {
                        self.buf.push_str(&format!("{}\n", stripped[s..].trim()));
                    }
                    return Ok(());
                }
                if data.contains("stty echo icanon") {
                    self.restored = true;
                    return Ok(());
                }
                if self.fail_next {
                    self.fail_next = false;
                    return Err("uart write failed".into());
                }
                Ok(())
            }
            fn read_from(&mut self, since: u64, max: usize) -> Result<(String, u64)> {
                let s = (since as usize).min(self.buf.len());
                let e = (s + max).min(self.buf.len());
                Ok((self.buf[s..e].to_owned(), e as u64))
            }
            fn wait_for(&mut self, pattern: &str, _timeout: Duration, since: u64) -> Result<u64> {
                let s = (since as usize).min(self.buf.len());
                self.buf[s..]
                    .find(pattern)
                    .map(|rel| (s + rel) as u64)
                    .ok_or_else(|| format!("pattern {pattern:?} not found").into())
            }
        }
        let mut ch = FailAfterStty {
            buf: String::new(),
            sent: Vec::new(),
            fail_next: false,
            restored: false,
        };
        assert!(put_bytes(&mut ch, b"abc", "/x", SerialEncoding::Base64, false).is_err());
        assert!(ch.restored, "stty must be restored on send error");
    }
}
