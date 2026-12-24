//! TOML scenario runner for `origami guest interact`.

use origami_machine::Result;
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestPathSpec {
    Push { local: String, remote: String },
    Pull { remote: String, local: String },
}

/// Split `SRC`/`DST` where exactly one side uses the `guest:<PATH>` prefix.
pub fn parse_guest_cp(src: &str, dst: &str) -> Result<GuestPathSpec> {
    match (src.strip_prefix("guest:"), dst.strip_prefix("guest:")) {
        (None, Some(remote)) if !remote.is_empty() => Ok(GuestPathSpec::Push {
            local: src.to_owned(),
            remote: remote.to_owned(),
        }),
        (Some(remote), None) if !remote.is_empty() => Ok(GuestPathSpec::Pull {
            remote: remote.to_owned(),
            local: dst.to_owned(),
        }),
        (Some(_), Some(_)) => Err("only one of SRC or DST may use the guest:<PATH> prefix".into()),
        (None, None) => Err("one of SRC or DST must use the guest:<PATH> prefix".into()),
        _ => Err("guest:<PATH> cannot be empty".into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpStep {
    pub src: String,
    pub dst: String,
    pub via: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub expect: Option<String>,
    pub send: Option<String>,
    pub exec: Option<String>,
    pub cp: Option<CpStep>,
    pub sleep_ms: Option<u64>,
    pub timeout_ms: u64,
}

impl Step {
    pub fn kind(&self) -> &'static str {
        if self.exec.is_some() {
            "exec"
        } else if self.cp.is_some() {
            "cp"
        } else if self.send.is_some() {
            "send"
        } else if self.expect.is_some() {
            "expect"
        } else if self.sleep_ms.is_some() {
            "sleep"
        } else {
            "noop"
        }
    }
}

/// Parse a `[[step]]` TOML scenario document.
pub fn parse_scenario(text: &str) -> Result<Vec<Step>> {
    let doc: toml::Value = toml::from_str(text).map_err(|e| format!("parse scenario TOML: {e}"))?;
    let arr = doc
        .get("step")
        .and_then(toml::Value::as_array)
        .ok_or("scenario TOML must contain a [[step]] array")?;
    let mut steps = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let tbl = item
            .as_table()
            .ok_or_else(|| format!("step {i} must be a TOML table"))?;
        let opt_str = |k: &str| -> Result<Option<String>> {
            match tbl.get(k) {
                None => Ok(None),
                Some(v) => v
                    .as_str()
                    .map(|s| Some(s.to_owned()))
                    .ok_or_else(|| format!("step {i} field '{k}' must be a string").into()),
            }
        };
        let opt_u64 = |k: &str| -> Result<Option<u64>> {
            match tbl.get(k) {
                None => Ok(None),
                Some(v) => v
                    .as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .map(Some)
                    .ok_or_else(|| {
                        format!("step {i} field '{k}' must be a non-negative integer").into()
                    }),
            }
        };
        let cp = match tbl.get("cp") {
            None => None,
            Some(v) => {
                let ct = v
                    .as_table()
                    .ok_or_else(|| format!("step {i} field 'cp' must be a table"))?;
                let src = ct
                    .get("src")
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| format!("step {i} cp.src must be a string"))?;
                let dst = ct
                    .get("dst")
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| format!("step {i} cp.dst must be a string"))?;
                let via = ct
                    .get("via")
                    .and_then(toml::Value::as_str)
                    .unwrap_or("auto");
                Some(CpStep {
                    src: src.to_owned(),
                    dst: dst.to_owned(),
                    via: via.to_owned(),
                })
            }
        };
        steps.push(Step {
            expect: opt_str("expect")?,
            send: opt_str("send")?,
            exec: opt_str("exec")?,
            cp,
            sleep_ms: opt_u64("sleep_ms")?,
            timeout_ms: opt_u64("timeout_ms")?.unwrap_or(DEFAULT_TIMEOUT_MS),
        });
    }
    Ok(steps)
}

/// Run a parsed scenario sequentially against a running guest via the runner HTTP API.
pub fn run_scenario(control_dir: &Path, steps: &[Step], line: &str, take_lease: bool) -> Value {
    let total_start = Instant::now();
    let mut results = Vec::with_capacity(steps.len());
    let mut all_ok = true;
    let mut cursor: Option<u64> = None;

    for (index, step) in steps.iter().enumerate() {
        let start = Instant::now();
        let outcome = run_step(control_dir, step, line, take_lease, &mut cursor);
        let elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        match outcome {
            Ok(detail) => {
                results.push(json!({
                    "index": index,
                    "kind": step.kind(),
                    "ok": true,
                    "elapsed_ms": elapsed_ms,
                    "detail": detail,
                }));
            }
            Err(err) => {
                all_ok = false;
                results.push(json!({
                    "index": index,
                    "kind": step.kind(),
                    "ok": false,
                    "elapsed_ms": elapsed_ms,
                    "error": err.to_string(),
                }));
                break;
            }
        }
    }

    json!({
        "ok": all_ok,
        "steps": results,
        "total_ms": total_start.elapsed().as_millis().min(u64::MAX as u128) as u64,
    })
}

fn run_step(
    control_dir: &Path,
    step: &Step,
    line: &str,
    take_lease: bool,
    cursor: &mut Option<u64>,
) -> Result<Value> {
    if let Some(ms) = step.sleep_ms {
        std::thread::sleep(Duration::from_millis(ms));
        if step.send.is_none() && step.expect.is_none() && step.exec.is_none() && step.cp.is_none()
        {
            return Ok(json!({ "slept_ms": ms }));
        }
    }
    if let Some(cmd) = &step.exec {
        let res = origami_host::client::guest_exec(
            control_dir,
            cmd,
            Some("root"),
            None,
            line,
            Some(step.timeout_ms),
            take_lease,
        )?;
        let rc = res["exit_code"].as_i64().unwrap_or(-1);
        let stdout = res["stdout"].as_str().unwrap_or("");
        if let Some(want) = &step.expect {
            if !stdout.contains(want) {
                return Err(format!("exec stdout did not contain {want:?}: {stdout:?}").into());
            }
        } else if rc != 0 {
            return Err(format!("exec exited with status {rc}: {stdout:?}").into());
        }
        return Ok(res);
    }
    if let Some(cp) = &step.cp {
        let spec = parse_guest_cp(&cp.src, &cp.dst)?;
        return match spec {
            GuestPathSpec::Push { local, remote } => origami_host::client::guest_cp_put(
                control_dir,
                Path::new(&local),
                &remote,
                &cp.via,
                line,
                take_lease,
            ),
            GuestPathSpec::Pull { remote, local } => origami_host::client::guest_cp_get(
                control_dir,
                &remote,
                Path::new(&local),
                &cp.via,
                line,
                take_lease,
            ),
        };
    }
    if let Some(text) = &step.send {
        if cursor.is_none() {
            let tail = origami_host::client::serial_read_line(control_dir, line, None, Some(0))?;
            *cursor = tail["next"].as_u64();
        }
        origami_host::client::serial_send_line(control_dir, line, text)?;
    }
    if let Some(pattern) = &step.expect {
        let res = origami_host::client::serial_wait_line(
            control_dir,
            line,
            pattern,
            step.timeout_ms,
            *cursor,
        )?;
        // The offset is just past the match.
        if let Some(off) = res["offset"].as_u64() {
            *cursor = Some(off);
        }
        return Ok(res);
    }
    Ok(json!({ "sent": step.send }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_scenario_and_guest_cp_specs() {
        let toml = r#"
[[step]]
expect = "login:"
timeout_ms = 2000

[[step]]
send = "root\r"

[[step]]
exec = "uname -s"
expect = "IRIX"

[[step]]
cp = { src = "./in.bin", dst = "guest:/tmp/in.bin", via = "serial" }

[[step]]
sleep_ms = 25
"#;
        let steps = parse_scenario(toml).unwrap();
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[0].kind(), "expect");
        assert_eq!(steps[0].timeout_ms, 2000);
        assert_eq!(steps[1].kind(), "send");
        assert_eq!(steps[2].kind(), "exec");
        assert_eq!(steps[3].kind(), "cp");
        assert_eq!(steps[3].cp.as_ref().unwrap().via, "serial");
        assert_eq!(steps[4].kind(), "sleep");

        assert_eq!(
            parse_guest_cp("./a", "guest:/tmp/a").unwrap(),
            GuestPathSpec::Push {
                local: "./a".into(),
                remote: "/tmp/a".into(),
            }
        );
        assert_eq!(
            parse_guest_cp("guest:/var/log/a", "./a").unwrap(),
            GuestPathSpec::Pull {
                remote: "/var/log/a".into(),
                local: "./a".into(),
            }
        );
        assert!(parse_guest_cp("./a", "./b").is_err());
        assert!(parse_guest_cp("guest:/a", "guest:/b").is_err());
    }

    #[test]
    fn run_scenario_executes_steps_and_reports_pass_and_fail() {
        use origami_protocol::{
            Conn, GuestExecParams, GuestFileParams, GuestFileStream, Handler, Outcome, Reply,
            Request, Server,
        };
        use std::io::{Cursor, Read};
        use std::sync::{Arc, Mutex};

        struct FakeGuest {
            buf: Mutex<String>,
            files: Mutex<std::collections::HashMap<String, Vec<u8>>>,
        }

        impl Handler for FakeGuest {
            fn engine(&self) -> String {
                "fake".into()
            }

            fn handle(&self, _conn: &Conn, req: Request) -> Outcome {
                match req {
                    Request::Ping {} => Outcome::Reply(Reply::ok()),
                    Request::SerialRead { .. } => {
                        let n = self.buf.lock().unwrap().len() as u64;
                        Outcome::Reply(Reply::data(
                            json!({ "line": "console", "data": "", "next": n }),
                        ))
                    }
                    Request::SerialSend { data, .. } => {
                        let mut b = self.buf.lock().unwrap();
                        b.push_str(&data);
                        if data.contains("root") {
                            b.push_str("ORIGAMIsh> ");
                        }
                        Outcome::Reply(Reply::ok())
                    }
                    Request::WaitSerial { pattern, since, .. } => {
                        let b = self.buf.lock().unwrap();
                        let s = since.unwrap_or(0) as usize;
                        match b[s.min(b.len())..].find(&pattern.as_slice()[0]) {
                            Some(rel) => Outcome::Reply(Reply::data(json!({
                                "line": "console",
                                "offset": (s + rel + pattern.as_slice()[0].len()) as u64,
                            }))),
                            None => Outcome::Reply(Reply::err(
                                origami_protocol::ErrorKind::Timeout,
                                "not found",
                            )),
                        }
                    }
                    _ => Outcome::Reply(Reply::err(
                        origami_protocol::ErrorKind::Unsupported,
                        "unsupported",
                    )),
                }
            }

            fn guest_exec(&self, params: GuestExecParams) -> std::result::Result<Value, Reply> {
                if params.command == "fail-now" {
                    return Ok(json!({
                        "stdout": "nope\n",
                        "exit_code": 9,
                        "duration_ms": 1,
                        "os": "IRIX64",
                        "staged": false,
                    }));
                }
                Ok(json!({
                    "stdout": "IRIX64\n",
                    "exit_code": 0,
                    "duration_ms": 1,
                    "os": "IRIX64",
                    "staged": false,
                }))
            }

            fn guest_put_file(
                &self,
                params: GuestFileParams,
                reader: &mut dyn Read,
            ) -> std::result::Result<Value, Reply> {
                let mut data = Vec::new();
                reader.read_to_end(&mut data).unwrap();
                let len = data.len() as u64;
                self.files.lock().unwrap().insert(params.path.clone(), data);
                Ok(json!({
                    "path": params.path,
                    "transport": "serial",
                    "bytes": len,
                    "crc": 123,
                }))
            }

            fn guest_get_file(
                &self,
                params: GuestFileParams,
            ) -> std::result::Result<GuestFileStream, Reply> {
                let data = self
                    .files
                    .lock()
                    .unwrap()
                    .get(&params.path)
                    .cloned()
                    .unwrap_or_default();
                let len = data.len() as u64;
                Ok(GuestFileStream {
                    reader: Box::new(Cursor::new(data)),
                    len: Some(len),
                    transport: "serial".into(),
                    crc: Some(123),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let src = dir.path().join("in.txt");
        let dst = dir.path().join("out.txt");
        std::fs::write(&src, b"scenario-payload").unwrap();

        let server = Server::bind(
            "127.0.0.1:0",
            Arc::new(FakeGuest {
                buf: Mutex::default(),
                files: Mutex::default(),
            }),
        )
        .unwrap();
        origami_machine::control::write(
            dir.path(),
            &origami_machine::control::Record {
                control_port: server.local_addr().port(),
                ..Default::default()
            },
        )
        .unwrap();

        let toml = format!(
            r#"
[[step]]
send = "root\r"
expect = "ORIGAMIsh>"
timeout_ms = 2000

[[step]]
exec = "uname -s"
expect = "IRIX64"

[[step]]
cp = {{ src = '{}', dst = "guest:/tmp/in.txt", via = "serial" }}

[[step]]
cp = {{ src = "guest:/tmp/in.txt", dst = '{}', via = "serial" }}
"#,
            src.display(),
            dst.display()
        );
        let steps = parse_scenario(&toml).unwrap();
        let report = run_scenario(dir.path(), &steps, "", false);
        assert_eq!(report["ok"], true, "report={report}");
        assert_eq!(report["steps"].as_array().unwrap().len(), 4);
        assert_eq!(std::fs::read(&dst).unwrap(), b"scenario-payload");

        let fail_steps = parse_scenario("[[step]]\nexec = \"fail-now\"\n").unwrap();
        let fail_report = run_scenario(dir.path(), &fail_steps, "", false);
        assert_eq!(fail_report["ok"], false);
        assert_eq!(fail_report["steps"][0]["ok"], false);
    }
}
