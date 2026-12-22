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
    json!({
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
                    "summary": "Wait for a literal pattern on a serial line",
                    "parameters": [
                        { "name": "line", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "200": { "description": "Reply envelope with matched offset" } }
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
            "/v1/screen/shot": {
                "get": {
                    "summary": "Capture display head as PNG image",
                    "parameters": [
                        { "name": "head", "in": "query", "schema": { "type": "integer", "default": 0 } }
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
            }
        },
        "components": {
            "schemas": {
                "Reply": reply
            }
        }
    })
}
