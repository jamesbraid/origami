//! The control protocol a runner serves on its loopback control socket.
//!
//! Each running machine serves synchronous HTTP/1.1 over `Stream`, with JSON
//! RPC endpoints documented by `/openapi.json`, chunked Server-Sent Events on
//! `GET /v1/events`, PNG screendumps on `GET /v1/screen/shot`, and RFC 6455
//! WebSocket console streams on `GET /v1/serial/{line}/ws`.
//!
//! [`Client`] and [`Server`] are plain `std::net` and threads; nothing here
//! needs an async runtime.

// The OpenAPI document is one json! literal, deeper than the default allows.
#![recursion_limit = "256"]

mod client;
mod frame;
mod http;
mod message;
mod openapi;
mod server;
mod stream;

pub use client::{Client, ClientError};
pub use frame::{RawStream, RawWriter};
pub use http::{write_response, HttpError, HttpReader, HttpRequest, HttpResponse, MAX_BODY_BYTES};
pub use message::{
    BootOffsetData, ConsoleData, ErrorKind, Event, Patterns, PingData, Reply, Request, Verb,
    PROTOCOL,
};
pub use server::{
    Conn, DebugHangParams, DebugMemParams, DebugRawParams, DebugTranslateParams, EventSender,
    GuestBootParams, GuestExecParams, GuestFileParams, GuestFileStream, Handler, InputRequest,
    Outcome, PcapSource, ScreenPixelParams, ScreenShotParams, ScreenWaitParams, Server,
};
pub use stream::Stream;
