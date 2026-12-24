use serde_json::{json, Value};

/// OpenAPI 3.1 schema for the runner HTTP control plane.
pub fn schema() -> Value {
    let reply = json!({
        "type": "object",
        "required": ["ok"],
        "properties": {
            "ok": { "type": "boolean" },
            "data": {},
            "error": { "type": "string" },
            "kind": { "type": "string" }
        }
    });
    let mut doc = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Origami Runner Control API",
            "version": "1"
        },
        "paths": {
            "/openapi.json": {
                "get": {
                    "summary": "OpenAPI schema for this runner",
                    "responses": { "200": { "description": "OpenAPI 3.1 JSON document" } }
                }
            },
            "/v1/ping": {
                "get": {
                    "summary": "Protocol version, engine name, and supported verbs",
                    "responses": { "200": { "description": "Reply envelope with PingData" } }
                }
            },
            "/v1/status": {
                "get": {
                    "summary": "Runner and machine status",
                    "responses": { "200": { "description": "Reply envelope with status" } }
                }
            },
            "/v1/events": {
                "get": {
                    "summary": "Server-sent event stream for lifecycle and console lease notices",
                    "responses": { "200": { "description": "Chunked text/event-stream" } }
                }
            },
            "/v1/logs": {
                "get": {
                    "summary": "Read or follow runner, shares, or serial UART logs",
                    "parameters": [
                        { "name": "stream", "in": "query", "schema": { "type": "string", "default": "runner" } },
                        { "name": "since", "in": "query", "schema": { "type": "integer" } },
                        { "name": "lines", "in": "query", "schema": { "type": "integer" } },
                        { "name": "follow", "in": "query", "schema": { "type": "boolean", "default": false } }
                    ],
                    "responses": {
                        "200": { "description": "Reply envelope with log content/offset, or text/event-stream when follow=true" }
                    }
                }
            },
            "/v1/port": {
                "get": {
                    "summary": "List bound peripheral ports",
                    "responses": { "200": { "description": "Reply envelope with bound ports" } }
                }
            },
            "/v1/port/{name}/bind": {
                "post": {
                    "summary": "Bind a secondary UART or parallel port (plp0) to a Unix or TCP socket (raw or rfc2217)",
                    "parameters": [
                        { "name": "name", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with binding metadata" } }
                }
            },
            "/v1/port/{name}/unbind": {
                "post": {
                    "summary": "Remove a port binding made on the running machine",
                    "parameters": [
                        { "name": "name", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope naming the unbound port" } }
                }
            },
            "/v1/serial": {
                "get": {
                    "summary": "List active UARTs with ring offsets, lease holders, and bound sockets",
                    "responses": { "200": { "description": "Reply envelope with active UARTs" } }
                }
            },
            "/v1/lifecycle/{action}": {
                "post": {
                    "summary": "Control machine lifecycle (stop, quit, reset, power-button, nmi, pause, resume, cont, audio-mute)",
                    "parameters": [{
                        "name": "action",
                        "in": "path",
                        "required": true,
                        "schema": {
                            "type": "string",
                            "enum": ["stop", "quit", "reset", "power-button", "nmi", "pause", "resume", "cont", "audio-mute"]
                        }
                    }],
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/serial/{line}": {
                "get": {
                    "summary": "Read buffered serial output from a ring offset",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } },
                        { "name": "since", "in": "query", "schema": { "type": "integer" } },
                        { "name": "max", "in": "query", "schema": { "type": "integer" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with serial bytes" } }
                }
            },
            "/v1/serial/{line}/send": {
                "post": {
                    "summary": "Write bytes to a serial line (JSON {\"data\": ...} or raw body)",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/serial/{line}/wait": {
                "post": {
                    "summary": "Wait for the first of one or more literal patterns on a serial line",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with the matched pattern and offset" } }
                }
            },
            "/v1/serial/{line}/lease": {
                "post": {
                    "summary": "Acquire the console input lease",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with lease grant" } }
                }
            },
            "/v1/serial/{line}/release": {
                "post": {
                    "summary": "Release the console input lease",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with ctrl_u flag" } }
                }
            },
            "/v1/serial/{line}/break-lease": {
                "post": {
                    "summary": "Force-release another client's console lease",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with broken connection id" } }
                }
            },
            "/v1/serial/{line}/ws": {
                "get": {
                    "summary": "Interactive RFC 6455 WebSocket console stream",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } },
                        { "name": "lease", "in": "query", "schema": { "type": "boolean" } },
                        { "name": "from", "in": "query", "schema": { "type": "integer" } }
                    ],
                    "responses": { "101": { "description": "WebSocket upgrade" } }
                }
            },
            "/v1/drive/{name}/load": {
                "post": {
                    "summary": "Load media path into a removable drive, or stream an application/x-tar body to build ISO9660 or SIMH .tap media",
                    "parameters": [
                        { "name": "name", "in": "path", "required": true, "schema": { "type": "string" } },
                        { "name": "format", "in": "query", "schema": { "type": "string", "enum": ["iso", "tap"] } },
                        { "name": "volume_id", "in": "query", "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/drive/{name}/eject": {
                "post": {
                    "summary": "Eject media from a removable drive, optionally extracting a .tap tape back as application/x-tar",
                    "parameters": [
                        { "name": "name", "in": "path", "required": true, "schema": { "type": "string" } },
                        { "name": "extract", "in": "query", "schema": { "type": "boolean", "default": false } }
                    ],
                    "responses": {
                        "200": { "description": "Reply envelope, or chunked application/x-tar stream when extract=true" }
                    }
                }
            },
            "/v1/net/pcap": {
                "get": {
                    "summary": "Stream classic libpcap packets from the userspace Ethernet switch",
                    "responses": {
                        "200": {
                            "description": "Chunked application/vnd.tcpdump.pcap stream",
                            "content": { "application/vnd.tcpdump.pcap": { "schema": { "type": "string", "format": "binary" } } }
                        },
                        "501": { "description": "Packet capture is not active on this runner" }
                    }
                }
            },
            "/v1/guest/state": {
                "get": {
                    "summary": "Classify the active guest console prompt",
                    "parameters": [
                        { "name": "line", "in": "query", "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with state, matched_line, and offset" } }
                }
            },
            "/v1/guest/boot": {
                "post": {
                    "summary": "Drive guest boot transitions to prom, login, shell, or desktop",
                    "responses": {
                        "200": { "description": "Reply envelope with boot result" },
                        "409": { "description": "Another connection holds the console lease" }
                    }
                }
            },
            "/v1/guest/exec": {
                "post": {
                    "summary": "Run a command or script in a normalized guest /bin/sh",
                    "responses": {
                        "200": { "description": "Reply envelope with stdout, exit_code, duration_ms, and os" },
                        "409": { "description": "Another connection holds the console lease" }
                    }
                }
            },
            "/v1/guest/files": {
                "put": {
                    "summary": "Push raw file bytes to a guest path via nfs, ssh, tape, cdrom, or serial",
                    "parameters": [
                        { "name": "path", "in": "query", "required": true, "schema": { "type": "string" } },
                        { "name": "via", "in": "query", "schema": { "type": "string", "default": "auto" } },
                        { "name": "line", "in": "query", "schema": { "type": "string" } },
                        { "name": "take_lease", "in": "query", "schema": { "type": "boolean", "default": false } },
                        { "name": "user", "in": "query", "schema": { "type": "string" } },
                        { "name": "password", "in": "query", "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "200": { "description": "Reply envelope with transport, bytes, and cksum" },
                        "409": { "description": "Another connection holds the console lease" }
                    }
                },
                "get": {
                    "summary": "Pull raw file bytes from a guest path via nfs, ssh, tape, or serial",
                    "parameters": [
                        { "name": "path", "in": "query", "required": true, "schema": { "type": "string" } },
                        { "name": "via", "in": "query", "schema": { "type": "string", "default": "auto" } },
                        { "name": "line", "in": "query", "schema": { "type": "string" } },
                        { "name": "take_lease", "in": "query", "schema": { "type": "boolean", "default": false } },
                        { "name": "user", "in": "query", "schema": { "type": "string" } },
                        { "name": "password", "in": "query", "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "Raw file bytes",
                            "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } }
                        },
                        "409": { "description": "Another connection holds the console lease" }
                    }
                }
            },
            "/v1/screen/shot": {
                "get": {
                    "summary": "Capture display head as PNG image",
                    "parameters": [
                        { "name": "head", "in": "query", "schema": { "type": "integer", "default": 0 } },
                        { "name": "crop", "in": "query", "schema": { "type": "string", "description": "x,y,w,h" } },
                        { "name": "max_width", "in": "query", "schema": { "type": "integer" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "PNG screenshot",
                            "content": { "image/png": { "schema": { "type": "string", "format": "binary" } } }
                        }
                    }
                },
                "post": {
                    "summary": "Capture display head to a host filesystem path",
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/screen/pixel": {
                "get": {
                    "summary": "Read RGB pixel at (head, x, y) and current frame hash",
                    "parameters": [
                        { "name": "head", "in": "query", "schema": { "type": "integer", "default": 0 } },
                        { "name": "x", "in": "query", "required": true, "schema": { "type": "integer" } },
                        { "name": "y", "in": "query", "required": true, "schema": { "type": "integer" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with head, x, y, r, g, b, and frame_hash" } }
                }
            },
            "/v1/screen/wait": {
                "post": {
                    "summary": "Wait for frame-hash stability or golden PNG match",
                    "responses": { "200": { "description": "Reply envelope with stable, matched, frame_hash, elapsed_ms, and optional diff" } }
                }
            },
            "/v1/input": {
                "post": {
                    "summary": "Run batched HID sequence (move, click, drag, key, type, wait_ms, wait_quiet)",
                    "responses": { "200": { "description": "Reply envelope with steps_executed, events_sent, woken, and cursor" } }
                }
            }
        },
        "components": {
            "schemas": {
                "Reply": reply
            }
        }
    });
    if let Some(paths) = doc["paths"].as_object_mut() {
        let debug_paths = json!({
            "/v1/debug/status": {
                "get": {
                    "summary": "Per-vCPU run state, current PC, architecture, and GDB stub port",
                    "responses": { "200": { "description": "Reply envelope with running, gdb_port, arch, and cpus" } }
                }
            },
            "/v1/debug/pause": {
                "post": {
                    "summary": "Halt guest execution for debugging",
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/debug/resume": {
                "post": {
                    "summary": "Resume halted guest execution",
                    "responses": { "200": { "description": "Reply envelope" } }
                }
            },
            "/v1/debug/regs": {
                "get": {
                    "summary": "Schema-driven register banks for a vCPU",
                    "parameters": [
                        { "name": "cpu", "in": "query", "schema": { "type": "integer", "default": 0 } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with arch, cpu, and groups" } }
                }
            },
            "/v1/debug/mem": {
                "get": {
                    "summary": "Read virtual or physical guest memory",
                    "parameters": [
                        { "name": "cpu", "in": "query", "schema": { "type": "integer", "default": 0 } },
                        { "name": "space", "in": "query", "schema": { "type": "string", "enum": ["virtual", "physical"], "default": "virtual" } },
                        { "name": "addr", "in": "query", "required": true, "schema": { "type": "string" } },
                        { "name": "len", "in": "query", "schema": { "type": "integer", "default": 64 } }
                    ],
                    "responses": {
                        "200": {
                            "description": "Raw bytes (application/octet-stream) or JSON hex when Accept: application/json",
                            "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } }
                        }
                    }
                }
            },
            "/v1/debug/translate": {
                "get": {
                    "summary": "Translate a virtual address or dump TLB entries",
                    "parameters": [
                        { "name": "cpu", "in": "query", "schema": { "type": "integer", "default": 0 } },
                        { "name": "addr", "in": "query", "schema": { "type": "string", "default": "0x0" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with translation or TLB dump" } }
                }
            },
            "/v1/debug/jit": {
                "get": {
                    "summary": "Engine translation rate, 1-instruction block storm flag, and host CPU stats",
                    "responses": { "200": { "description": "Reply envelope with JIT metrics" } }
                }
            },
            "/v1/debug/hang": {
                "post": {
                    "summary": "Run a spaced multi-sample hang and livelock probe",
                    "responses": { "200": { "description": "Reply envelope with verdict, distinct_pcs, storm, and samples" } }
                }
            },
            "/v1/debug/raw": {
                "post": {
                    "summary": "Send a multiplexed raw QMP/HMP or monitor command",
                    "responses": { "200": { "description": "Reply envelope with raw engine reply" } }
                }
            }
        });
        if let Some(extra) = debug_paths.as_object() {
            for (k, v) in extra {
                paths.insert(k.clone(), v.clone());
            }
        }
    }
    doc
}
