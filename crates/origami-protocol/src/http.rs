use std::io::{self, Read, Write};

pub const MAX_HEADER_BYTES: usize = 64 * 1024;
pub const MAX_HEADERS: usize = 64;
pub const MAX_BODY_BYTES: usize = 4 << 20;

#[derive(Debug)]
pub enum HttpError {
    Io(io::Error),
    TooLarge,
    Malformed(String),
}

impl From<io::Error> for HttpError {
    fn from(e: io::Error) -> Self {
        HttpError::Io(e)
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Io(e) => write!(f, "{e}"),
            HttpError::TooLarge => write!(f, "HTTP message exceeds size limit"),
            HttpError::Malformed(s) => write!(f, "malformed HTTP: {s}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// Buffered reader that preserves unconsumed bytes so a connection can upgrade
/// to WebSocket without losing data read ahead of the handshake.
pub struct HttpReader<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
}

impl<R: Read> HttpReader<R> {
    pub fn new(inner: R) -> Self {
        HttpReader {
            inner,
            buf: Vec::new(),
            pos: 0,
        }
    }

    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    pub fn into_parts(self) -> (R, Vec<u8>) {
        (self.inner, self.buf[self.pos..].to_vec())
    }

    pub fn has_buffered(&self) -> bool {
        self.pos < self.buf.len()
    }

    fn compact(&mut self) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    fn fill(&mut self) -> io::Result<usize> {
        self.compact();
        let mut chunk = [0u8; 8192];
        let n = loop {
            match self.inner.read(&mut chunk) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        };
        if n > 0 {
            self.buf.extend_from_slice(&chunk[..n]);
        }
        Ok(n)
    }

    fn read_header_block(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
        loop {
            let avail = &self.buf[self.pos..];
            if let Some(end) = find_header_end(avail) {
                let block = avail[..end].to_vec();
                self.pos += end;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Ok(Some(block));
            }
            if avail.len() > MAX_HEADER_BYTES {
                return Err(HttpError::TooLarge);
            }
            if self.fill()? == 0 {
                if self.pos == self.buf.len() {
                    return Ok(None);
                }
                return Err(HttpError::Malformed("truncated HTTP headers".into()));
            }
        }
    }

    fn read_exact_bytes(&mut self, len: usize) -> Result<Vec<u8>, HttpError> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let avail = self.buf.len() - self.pos;
            if avail > 0 {
                let take = avail.min(len - out.len());
                out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                continue;
            }
            if self.fill()? == 0 {
                return Err(HttpError::Malformed("truncated HTTP body".into()));
            }
        }
        Ok(out)
    }

    fn read_crlf_line(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
        loop {
            let avail = &self.buf[self.pos..];
            if let Some(i) = avail.iter().position(|&b| b == b'\n') {
                let mut line = avail[..i].to_vec();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.pos += i + 1;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Ok(Some(line));
            }
            if avail.len() > MAX_HEADER_BYTES {
                return Err(HttpError::TooLarge);
            }
            if self.fill()? == 0 {
                return Ok(None);
            }
        }
    }

    pub fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
        self.read_chunk_with_limit(MAX_BODY_BYTES)
    }

    pub fn read_chunk_with_limit(
        &mut self,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, HttpError> {
        let Some(size_line) = self.read_crlf_line()? else {
            return Ok(None);
        };
        let size_str = std::str::from_utf8(&size_line)
            .map_err(|_| HttpError::Malformed("invalid chunk size encoding".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(size_str, 16)
            .map_err(|_| HttpError::Malformed(format!("invalid chunk size {size_str:?}")))?;
        if len > max_bytes {
            return Err(HttpError::TooLarge);
        }
        if len == 0 {
            // Drain optional trailer headers ending in an empty line.
            while let Some(line) = self.read_crlf_line()? {
                if line.is_empty() {
                    break;
                }
            }
            return Ok(None);
        }
        let data = self.read_exact_bytes(len)?;
        let trailer = self.read_crlf_line()?;
        if !matches!(trailer.as_deref(), Some(b"")) {
            return Err(HttpError::Malformed("missing CRLF after chunk".into()));
        }
        Ok(Some(data))
    }

    fn read_chunked_body(&mut self) -> Result<Vec<u8>, HttpError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.read_chunk()? {
            if out.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(HttpError::TooLarge);
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    fn read_to_end_bounded(&mut self) -> Result<Vec<u8>, HttpError> {
        let mut out = self.buf[self.pos..].to_vec();
        self.buf.clear();
        self.pos = 0;
        if out.len() > MAX_BODY_BYTES {
            return Err(HttpError::TooLarge);
        }
        let mut chunk = [0u8; 8192];
        loop {
            match self.inner.read(&mut chunk) {
                Ok(0) => return Ok(out),
                Ok(n) => {
                    if out.len() + n > MAX_BODY_BYTES {
                        return Err(HttpError::TooLarge);
                    }
                    out.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub fn read_request_head(&mut self) -> Result<Option<HttpRequest>, HttpError> {
        let Some(raw) = self.read_header_block()? else {
            return Ok(None);
        };
        let mut hdrs = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut req = httparse::Request::new(&mut hdrs);
        match req
            .parse(&raw)
            .map_err(|e| HttpError::Malformed(e.to_string()))?
        {
            httparse::Status::Complete(_) => {}
            httparse::Status::Partial => {
                return Err(HttpError::Malformed("incomplete HTTP request".into()));
            }
        }
        let method = req
            .method
            .ok_or_else(|| HttpError::Malformed("missing method".into()))?
            .to_owned();
        let target = req
            .path
            .ok_or_else(|| HttpError::Malformed("missing target".into()))?
            .to_owned();
        let version = req.version.unwrap_or(1);
        let headers = req
            .headers
            .iter()
            .map(|h| {
                (
                    h.name.to_owned(),
                    String::from_utf8_lossy(h.value).trim().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_owned(), q.to_owned()),
            None => (target.clone(), String::new()),
        };
        Ok(Some(HttpRequest {
            method,
            target,
            path,
            query,
            version,
            headers,
            body: Vec::new(),
        }))
    }

    pub fn read_body_bytes(&mut self, headers: &[(String, String)]) -> Result<Vec<u8>, HttpError> {
        if is_chunked(headers) {
            self.read_chunked_body()
        } else if let Some(len) = content_length(headers)? {
            if len > MAX_BODY_BYTES {
                return Err(HttpError::TooLarge);
            }
            self.read_exact_bytes(len)
        } else {
            Ok(Vec::new())
        }
    }

    pub fn body_reader<'a>(
        &'a mut self,
        headers: &[(String, String)],
    ) -> Result<BodyReader<'a, R>, HttpError> {
        if is_chunked(headers) {
            Ok(BodyReader {
                reader: self,
                mode: BodyMode::Chunked {
                    chunk_left: 0,
                    done: false,
                },
            })
        } else if let Some(len) = content_length(headers)? {
            Ok(BodyReader {
                reader: self,
                mode: BodyMode::Fixed(len as u64),
            })
        } else {
            Ok(BodyReader {
                reader: self,
                mode: BodyMode::Fixed(0),
            })
        }
    }

    fn read_some_bytes(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.buf.len() {
            let take = (self.buf.len() - self.pos).min(dst.len());
            dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            return Ok(take);
        }
        loop {
            match self.inner.read(dst) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn read_request(&mut self) -> Result<Option<HttpRequest>, HttpError> {
        let Some(mut req) = self.read_request_head()? else {
            return Ok(None);
        };
        req.body = self.read_body_bytes(&req.headers)?;
        Ok(Some(req))
    }

    pub fn read_response_head(&mut self) -> Result<Option<HttpResponse>, HttpError> {
        let Some(raw) = self.read_header_block()? else {
            return Ok(None);
        };
        let mut hdrs = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut resp = httparse::Response::new(&mut hdrs);
        match resp
            .parse(&raw)
            .map_err(|e| HttpError::Malformed(e.to_string()))?
        {
            httparse::Status::Complete(_) => {}
            httparse::Status::Partial => {
                return Err(HttpError::Malformed("incomplete HTTP response".into()));
            }
        }
        let status = resp
            .code
            .ok_or_else(|| HttpError::Malformed("missing status code".into()))?;
        let reason = resp.reason.unwrap_or("").to_owned();
        let headers = resp
            .headers
            .iter()
            .map(|h| {
                (
                    h.name.to_owned(),
                    String::from_utf8_lossy(h.value).trim().to_owned(),
                )
            })
            .collect();
        Ok(Some(HttpResponse {
            status,
            reason,
            headers,
            body: Vec::new(),
        }))
    }

    pub fn read_response(&mut self) -> Result<Option<HttpResponse>, HttpError> {
        let Some(mut resp) = self.read_response_head()? else {
            return Ok(None);
        };
        if matches!(resp.status, 100..=199 | 204 | 304) {
            return Ok(Some(resp));
        }
        resp.body = if is_chunked(&resp.headers) {
            self.read_chunked_body()?
        } else if let Some(len) = content_length(&resp.headers)? {
            if len > MAX_BODY_BYTES {
                return Err(HttpError::TooLarge);
            }
            self.read_exact_bytes(len)?
        } else if resp.wants_close() {
            self.read_to_end_bounded()?
        } else {
            Vec::new()
        };
        Ok(Some(resp))
    }
}

enum BodyMode {
    Fixed(u64),
    Chunked { chunk_left: u64, done: bool },
}

/// Streaming reader over a single HTTP request or response body.
pub struct BodyReader<'a, R> {
    reader: &'a mut HttpReader<R>,
    mode: BodyMode,
}

impl<R: Read> Read for BodyReader<'_, R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        match &mut self.mode {
            BodyMode::Fixed(rem) => {
                if *rem == 0 {
                    return Ok(0);
                }
                let want = (*rem).min(dst.len() as u64) as usize;
                let n = self.reader.read_some_bytes(&mut dst[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated HTTP body",
                    ));
                }
                *rem -= n as u64;
                Ok(n)
            }
            BodyMode::Chunked { chunk_left, done } => {
                if *done {
                    return Ok(0);
                }
                while *chunk_left == 0 {
                    let Some(size_line) = self
                        .reader
                        .read_crlf_line()
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
                    else {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunk header",
                        ));
                    };
                    let size_str = std::str::from_utf8(&size_line)
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "invalid chunk size")
                        })?
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim();
                    let len = u64::from_str_radix(size_str, 16).map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid chunk size {size_str:?}"),
                        )
                    })?;
                    if len == 0 {
                        while let Some(line) = self.reader.read_crlf_line().map_err(|e| {
                            io::Error::new(io::ErrorKind::InvalidData, e.to_string())
                        })? {
                            if line.is_empty() {
                                break;
                            }
                        }
                        *done = true;
                        return Ok(0);
                    }
                    *chunk_left = len;
                }
                let want = (*chunk_left).min(dst.len() as u64) as usize;
                let n = self.reader.read_some_bytes(&mut dst[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated HTTP chunk body",
                    ));
                }
                *chunk_left -= n as u64;
                if *chunk_left == 0 {
                    let trailer = self
                        .reader
                        .read_crlf_line()
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                    if !matches!(trailer.as_deref(), Some(b"")) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "missing CRLF after chunk",
                        ));
                    }
                }
                Ok(n)
            }
        }
    }
}

pub struct HttpRequest {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: String,
    pub version: u8,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    pub fn wants_close(&self) -> bool {
        match self.header("connection") {
            Some(v) if v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close")) => true,
            Some(v)
                if v.split(',')
                    .any(|t| t.trim().eq_ignore_ascii_case("keep-alive")) =>
            {
                false
            }
            _ => self.version == 0,
        }
    }

    pub fn is_ws_upgrade(&self) -> bool {
        self.header("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            && self.header("connection").is_some_and(|v| {
                v.split(',')
                    .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
            })
    }

    pub fn query_param(&self, key: &str) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        for pair in self.query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if decode_component(k) == key {
                    return Some(decode_component(v));
                }
            } else if decode_component(pair) == key {
                return Some(String::new());
            }
        }
        None
    }

    pub fn serialize_head(&self) -> Vec<u8> {
        let mut out = format!("{} {} HTTP/1.1\r\n", self.method, self.target).into_bytes();
        for (k, v) in &self.headers {
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(v.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out
    }
}

pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    pub fn wants_close(&self) -> bool {
        self.header("connection")
            .is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close")))
    }

    pub fn is_chunked(&self) -> bool {
        is_chunked(&self.headers)
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn is_chunked(headers: &[(String, String)]) -> bool {
    header_value(headers, "transfer-encoding").is_some_and(|v| {
        v.split(',')
            .any(|t| t.trim().eq_ignore_ascii_case("chunked"))
    })
}

fn content_length(headers: &[(String, String)]) -> Result<Option<usize>, HttpError> {
    let Some(val) = header_value(headers, "content-length") else {
        return Ok(None);
    };
    let n = val
        .trim()
        .parse::<usize>()
        .map_err(|_| HttpError::Malformed(format!("invalid Content-Length {val:?}")))?;
    Ok(Some(n))
}

pub fn status_reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

pub fn write_request_head(
    w: &mut impl Write,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
) -> io::Result<()> {
    let mut out = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\n").into_bytes();
    for (k, v) in headers {
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    w.write_all(&out)?;
    w.flush()
}

pub fn write_request(
    w: &mut impl Write,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    let mut out = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n",
        body.len()
    )
    .into_bytes();
    for (k, v) in headers {
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    w.write_all(&out)?;
    w.flush()
}

pub fn write_response(
    w: &mut impl Write,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    write_response_with_headers(w, status, &[("Content-Type", content_type)], body)
}

pub fn write_response_with_headers(
    w: &mut impl Write,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    let reason = status_reason(status);
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n",
        body.len()
    )
    .into_bytes();
    for (k, v) in headers {
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    w.write_all(&out)?;
    w.flush()
}

pub fn write_sse_head(w: &mut impl Write) -> io::Result<()> {
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n";
    w.write_all(head)?;
    w.flush()
}

pub fn write_chunk(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    w.write_all(&out)?;
    w.flush()
}

pub fn write_sse_event(w: &mut impl Write, event: &str, json_data: &str) -> io::Result<()> {
    let frame = format!("event: {event}\ndata: {json_data}\n\n");
    write_chunk(w, frame.as_bytes())
}

pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_digit(b >> 4));
            out.push(hex_digit(b & 0x0f));
        }
    }
    out
}

pub fn decode_component(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        _ => (b'A' + (v - 10)) as char,
    }
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
