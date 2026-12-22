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

const SEND_CHUNK: usize = 512;
const READ_WINDOW: usize = 256 * 1024;
const WAIT_TIMEOUT: Duration = Duration::from_secs(60);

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
    format!("{}_{}", std::process::id(), n)
}

fn validate_remote_path(path: &str, encoding: SerialEncoding) -> Result<()> {
    if path.is_empty() || path.contains('\0') || path.contains('\n') || path.contains('\r') {
        return Err(format!("invalid remote path: {path:?}").into());
    }
    if encoding == SerialEncoding::Uuencode && path.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(format!(
            "remote path cannot contain whitespace with uuencode: {path:?}"
        )
        .into());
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

fn parse_cksum(text: &str) -> Result<(u32, u64)> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(crc_s), Some(len_s)) = (parts.next(), parts.next()) {
            if let (Ok(crc), Ok(len)) = (crc_s.parse::<u32>(), len_s.parse::<u64>()) {
                return Ok((crc, len));
            }
        }
    }
    Err(format!("could not parse guest cksum output: {:?}", text.trim()).into())
}

fn probe_encoding(ch: &mut impl SerialChannel) -> Result<SerialEncoding> {
    let id = next_nonce();
    let beg = format!("__ORIGAMI_EB_{id}__");
    let end = format!("__ORIGAMI_EE_{id}__");
    let start = ch.head()?;
    let cmd = format!(
        "echo {}; (echo YQ== | base64 -d >/dev/null 2>&1 && echo B64) || echo UU; echo {}\n",
        split_marker(&beg),
        split_marker(&end)
    );
    ch.send(&cmd)?;
    let end_off = ch.wait_for(&end, Duration::from_secs(15), start)?;
    let output = read_range(ch, start, end_off + end.len() as u64)?;
    let body = extract_between(&output, &beg, &end)?;
    if body.lines().any(|l| l.trim() == "B64") {
        Ok(SerialEncoding::Base64)
    } else if body.lines().any(|l| l.trim() == "UU") {
        Ok(SerialEncoding::Uuencode)
    } else {
        Err(format!("unexpected encoding probe reply: {:?}", body.trim()).into())
    }
}

fn resolve_encoding(ch: &mut impl SerialChannel, requested: SerialEncoding) -> Result<SerialEncoding> {
    match requested {
        SerialEncoding::Auto => probe_encoding(ch),
        other => Ok(other),
    }
}

fn send_chunked(ch: &mut impl SerialChannel, payload: &str) -> Result<()> {
    let bytes = payload.as_bytes();
    let mut off = 0;
    while off < bytes.len() {
        let end = (off + SEND_CHUNK).min(bytes.len());
        let chunk = std::str::from_utf8(&bytes[off..end])
            .map_err(|_| "encoded serial payload must be ASCII")?;
        ch.send(chunk)?;
        off = end;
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
    let encoding = resolve_encoding(ch, requested)?;
    validate_remote_path(remote_path, encoding)?;
    let (expected_crc, expected_len) = cksum_bytes(data);

    let wire = if gzip {
        gzip_compress(data)?
    } else {
        data.to_vec()
    };

    let id = next_nonce();
    let eof = format!("__ORIGAMI_EOF_{id}__");
    let ckb = format!("__ORIGAMI_CKB_{id}__");
    let cke = format!("__ORIGAMI_CKE_{id}__");
    let quoted = shell_quote(remote_path);

    let (prologue, encoded) = match (encoding, gzip) {
        (SerialEncoding::Base64, false) => (
            format!(
                "_ostty=$(stty -g 2>/dev/null); stty -echo -icanon 2>/dev/null\nbase64 -d <<'{eof}' > {quoted}\n"
            ),
            encode_base64(&wire),
        ),
        (SerialEncoding::Base64, true) => (
            format!(
                "_ostty=$(stty -g 2>/dev/null); stty -echo -icanon 2>/dev/null\nbase64 -d <<'{eof}' | gzip -d > {quoted}\n"
            ),
            encode_base64(&wire),
        ),
        (SerialEncoding::Uuencode, false) => (
            format!(
                "_ostty=$(stty -g 2>/dev/null); stty -echo -icanon 2>/dev/null\nuudecode <<'{eof}'\n"
            ),
            encode_uu(&wire, remote_path),
        ),
        (SerialEncoding::Uuencode, true) => {
            let gz_path = format!("{remote_path}.gz");
            let gz_quoted = shell_quote(&gz_path);
            (
                format!(
                    "_ostty=$(stty -g 2>/dev/null); stty -echo -icanon 2>/dev/null\nuudecode <<'{eof}' && gzip -dc {gz_quoted} > {quoted} && rm -f {gz_quoted}\n"
                ),
                encode_uu(&wire, &gz_path),
            )
        }
        (SerialEncoding::Auto, _) => unreachable!("encoding already resolved"),
    };

    let start = ch.head()?;
    ch.send(&prologue)?;
    send_chunked(ch, &encoded)?;
    let epilogue = format!(
        "\n{eof}\n[ -n \"$_ostty\" ] && stty \"$_ostty\" 2>/dev/null || stty echo icanon 2>/dev/null\necho {}; cksum {quoted}; echo {}\n",
        split_marker(&ckb),
        split_marker(&cke)
    );
    ch.send(&epilogue)?;

    let timeout = WAIT_TIMEOUT + Duration::from_millis((encoded.len() as u64) / 8);
    let end_off = ch.wait_for(&cke, timeout, start)?;
    let output = read_range(ch, start, end_off + cke.len() as u64)?;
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
    let encoding = resolve_encoding(ch, requested)?;
    validate_remote_path(remote_path, encoding)?;

    let id = next_nonce();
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

    let start = ch.head()?;
    let cmd = format!(
        "echo {}; {encode_cmd}; echo {}; echo {}; cksum {quoted}; echo {}\n",
        split_marker(&beg),
        split_marker(&end),
        split_marker(&ckb),
        split_marker(&cke),
    );
    ch.send(&cmd)?;

    let end_off = ch.wait_for(&cke, WAIT_TIMEOUT, start)?;
    let output = read_range(ch, start, end_off + cke.len() as u64)?;
    let payload_block = extract_between(&output, &beg, &end)?;
    let cksum_block = extract_between(&output, &ckb, &cke)?;
    let (remote_crc, remote_len) = parse_cksum(cksum_block)?;

    let wire = match encoding {
        SerialEncoding::Base64 => decode_base64(payload_block)?,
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
    Ok((
        decoded,
        XferResult {
            crc: local_crc,
            bytes: local_len,
            encoding,
            gzip,
        },
    ))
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
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 4 != 0 {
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
            if line.starts_with("begin ") {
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
        corrupt_next_cksum: bool,
        stty_disabled: bool,
    }

    impl FakeShell {
        fn new(has_base64: bool) -> Self {
            Self {
                has_base64,
                files: HashMap::new(),
                buf: String::new(),
                pending_input: String::new(),
                corrupt_next_cksum: false,
                stty_disabled: false,
            }
        }

        fn emit(&mut self, s: &str) {
            self.buf.push_str(s);
        }

        fn handle_command_buffer(&mut self) {
            // Wait until the epilogue `echo __ORIGAMI_...__` line arrives.
            if self.pending_input.contains("base64 -d <<'")
                || self.pending_input.contains("uudecode <<'")
            {
                let Some(eof_start) = self.pending_input.find("<<'") else {
                    return;
                };
                let after = &self.pending_input[eof_start + 3..];
                let Some(eof_end) = after.find('\'') else {
                    return;
                };
                let eof = after[..eof_end].to_owned();
                let line_eof = format!("\n{eof}\n");
                let Some(pos) = self.pending_input.find(&line_eof) else {
                    return;
                };
                let after_eof = &self.pending_input[pos + line_eof.len()..];
                if !after_eof.replace("''", "").contains("__ORIGAMI_CKE_")
                    || !after_eof.ends_with('\n')
                {
                    return;
                }
                if self.pending_input.contains("stty -echo -icanon") {
                    self.stty_disabled = true;
                }
                let script = std::mem::take(&mut self.pending_input);
                let first_nl = script.find('\n').unwrap();
                let second_nl = script[first_nl + 1..].find('\n').unwrap() + first_nl + 1;
                let cmd_line = &script[first_nl + 1..second_nl];
                let payload = &script[second_nl + 1..pos];
                let rest = &script[pos + line_eof.len()..];

                if cmd_line.starts_with("base64 -d") {
                    let wire = decode_base64(payload).unwrap();
                    let raw = if cmd_line.contains("gzip -d") {
                        gzip_decompress(&wire).unwrap()
                    } else {
                        wire
                    };
                    let target = extract_redirect_target(cmd_line);
                    self.files.insert(target.clone(), raw);
                    self.emit_cksum_markers(&target, rest);
                } else if cmd_line.starts_with("uudecode") {
                    let begin_line = payload.lines().find(|l| l.starts_with("begin ")).unwrap();
                    let uu_target = begin_line.split_whitespace().nth(2).unwrap().to_owned();
                    let wire = decode_uu(payload).unwrap();
                    if cmd_line.contains("gzip -dc") {
                        let raw = gzip_decompress(&wire).unwrap();
                        let final_target = extract_redirect_target(cmd_line);
                        self.files.insert(final_target.clone(), raw);
                        self.emit_cksum_markers(&final_target, rest);
                    } else {
                        self.files.insert(uu_target.clone(), wire);
                        self.emit_cksum_markers(&uu_target, rest);
                    }
                }
                if rest.contains("stty echo icanon") {
                    self.stty_disabled = false;
                }
                return;
            }

            if !self.pending_input.ends_with('\n') {
                return;
            }
            let cmd = std::mem::take(&mut self.pending_input);
            // Echo with split quotes preserved, mimicking a real PTY.
            self.emit(&cmd);

            if cmd.contains("echo B64") {
                let beg = extract_echo_marker(&cmd, "__ORIGAMI_EB_");
                let end = extract_echo_marker(&cmd, "__ORIGAMI_EE_");
                self.emit(&format!("{beg}\n"));
                self.emit(if self.has_base64 { "B64\n" } else { "UU\n" });
                self.emit(&format!("{end}\n"));
                return;
            }

            if cmd.replace("''", "").contains("__ORIGAMI_BEG") {
                let beg = extract_echo_marker(&cmd, "__ORIGAMI_BEG_");
                let end = extract_echo_marker(&cmd, "__ORIGAMI_END_");
                let ckb = extract_echo_marker(&cmd, "__ORIGAMI_CKB_");
                let cke = extract_echo_marker(&cmd, "__ORIGAMI_CKE_");
                let target = extract_quoted_path(&cmd);
                let raw = self.files.get(&target).unwrap().clone();
                let is_gz = cmd.contains("gzip -c");
                let wire = if is_gz { gzip_compress(&raw).unwrap() } else { raw.clone() };
                let encoded = if cmd.contains("base64") {
                    encode_base64(&wire)
                } else {
                    encode_uu(&wire, "origami.bin")
                };
                self.emit(&format!("{beg}\n{encoded}{end}\n"));
                let (mut crc, len) = cksum_bytes(&raw);
                if self.corrupt_next_cksum {
                    crc ^= 1;
                    self.corrupt_next_cksum = false;
                }
                self.emit(&format!("{ckb}\n{crc} {len} {target}\n{cke}\n"));
            }
        }

        fn emit_cksum_markers(&mut self, target: &str, rest: &str) {
            let ckb = extract_echo_marker(rest, "__ORIGAMI_CKB_");
            let cke = extract_echo_marker(rest, "__ORIGAMI_CKE_");
            let (mut crc, len) = cksum_bytes(self.files.get(target).unwrap());
            if self.corrupt_next_cksum {
                crc ^= 0xDEAD;
                self.corrupt_next_cksum = false;
            }
            self.emit(&format!("{ckb}\n{crc} {len} {target}\n{cke}\n"));
        }
    }

    fn extract_echo_marker(cmd: &str, prefix: &str) -> String {
        let stripped = cmd.replace("''", "");
        let start = stripped.find(prefix).unwrap();
        let rest = &stripped[start..];
        let end = rest.find(';').or_else(|| rest.find('\n')).unwrap_or(rest.len());
        rest[..end].trim().to_owned()
    }

    fn extract_quoted_path(cmd: &str) -> String {
        let start = cmd.find('\'').unwrap();
        let rest = &cmd[start + 1..];
        // Skip split-quote markers by taking the last single-quoted path before `; echo`.
        let _ = rest;
        let parts: Vec<&str> = cmd.split("cksum '").collect();
        let after = parts[1];
        let end = after.find('\'').unwrap();
        after[..end].to_owned()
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
        }
    }

    #[test]
    fn serial_put_and_get_reject_checksum_mismatch() {
        let payload = b"integrity check payload\n";
        let mut sh = FakeShell::new(true);
        sh.corrupt_next_cksum = true;
        let err = put_bytes(&mut sh, payload, "/a/b", SerialEncoding::Base64, false).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");

        sh.corrupt_next_cksum = true;
        let err = get_bytes(&mut sh, "/a/b", SerialEncoding::Base64, false).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
    }
}
