//! Message protocol for the local named pipe.
//!
//! Frame: 4-byte little-endian payload length followed by a UTF-8 JSON
//! [`Envelope`]. Every frame is length-checked before it is read and
//! validated before it is acted on. One request and one response per
//! connection. The named pipe itself (security descriptor, timeouts) is in
//! `crashlens-platform-windows::pipe`; this crate works on any
//! `Read + Write` stream ([`call`], [`serve_one`]). See `docs/SECURITY.md`.

#![forbid(unsafe_code)]

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const PROTOCOL_VERSION: u16 = 1;
pub const PIPE_NAME: &str = r"\\.\pipe\CrashLens.Service.v1";
pub const HEADER_LEN: usize = 4;
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_CONFIG_TOML_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope<T> {
    pub version: u16,
    pub request_id: u32,
    pub body: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    GetStatus,
    GetLatestMetrics,
    GetPerformance,
    SetMonitoringPaused { paused: bool },
    ApplyConfig { toml: String },
    RequestAnalysis { incident_id: i64 },
}

impl Request {
    /// Requests that change service state or use significant resources.
    /// The server only accepts them from authorized callers.
    pub fn is_privileged(&self) -> bool {
        matches!(
            self,
            Self::SetMonitoringPaused { .. } | Self::ApplyConfig { .. } | Self::RequestAnalysis { .. }
        )
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::ApplyConfig { toml } if toml.len() > MAX_CONFIG_TOML_BYTES => Err(
                ProtocolError::InvalidField("apply_config.toml exceeds the size limit"),
            ),
            Self::RequestAnalysis { incident_id } if *incident_id <= 0 => Err(
                ProtocolError::InvalidField("request_analysis.incident_id must be positive"),
            ),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub app_version: String,
    pub schema_version: i64,
    pub monitoring_paused: bool,
    pub service_uptime_s: u64,
}

/// The latest readings the service holds in memory. `None` = unavailable.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LatestMetrics {
    pub sampled_utc_ms: Option<i64>,
    pub cpu_usage_pct: Option<f64>,
    pub memory_load_pct: Option<f64>,
    pub commit_pct: Option<f64>,
    pub gpu_usage_pct: Option<f64>,
    pub gpu_temp_c: Option<f64>,
    pub disk_busy_pct: Option<f64>,
    pub enhanced_sampling: bool,
}

/// CrashLens's own overhead and pipeline health.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Performance {
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<u64>,
    pub queue_capacity: u64,
    pub dropped_total: u64,
    pub committed_rows: u64,
    pub governor_level: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    UnsupportedVersion,
    AccessDenied,
    NotImplemented,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status(ServiceStatus),
    Metrics(LatestMetrics),
    Performance(Performance),
    Ack,
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("frame length {0} exceeds the limit of {max} bytes", max = MAX_FRAME_BYTES)]
    FrameTooLarge(usize),
    #[error("empty frame")]
    EmptyFrame,
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error("unsupported protocol version {0}")]
    UnsupportedVersion(u16),
    #[error("invalid field: {0}")]
    InvalidField(&'static str),
}

pub fn encode_frame<T: Serialize>(envelope: &Envelope<T>) -> Result<Vec<u8>, ProtocolError> {
    let payload =
        serde_json::to_vec(envelope).map_err(|e| ProtocolError::Malformed(e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(payload.len()));
    }
    let len = u32::try_from(payload.len()).map_err(|_| ProtocolError::FrameTooLarge(payload.len()))?;
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Validates a frame header before any payload is read or allocated.
pub fn parse_header(header: [u8; HEADER_LEN]) -> Result<usize, ProtocolError> {
    let len = u32::from_le_bytes(header) as usize;
    if len == 0 {
        Err(ProtocolError::EmptyFrame)
    } else if len > MAX_FRAME_BYTES {
        Err(ProtocolError::FrameTooLarge(len))
    } else {
        Ok(len)
    }
}

#[derive(Deserialize)]
struct VersionProbe {
    version: u16,
}

/// Parses a payload, checking the protocol version before the body.
pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<Envelope<T>, ProtocolError> {
    if payload.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(payload.len()));
    }
    let probe: VersionProbe =
        serde_json::from_slice(payload).map_err(|e| ProtocolError::Malformed(e.to_string()))?;
    if probe.version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(probe.version));
    }
    serde_json::from_slice(payload).map_err(|e| ProtocolError::Malformed(e.to_string()))
}

/// Parses and validates a request payload (without the length header).
pub fn decode_request(payload: &[u8]) -> Result<Envelope<Request>, ProtocolError> {
    let envelope = decode_payload::<Request>(payload)?;
    envelope.body.validate()?;
    Ok(envelope)
}

/// Transport or protocol failure.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("pipe i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

/// Reads one frame (header checked before the payload is allocated).
pub fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>, IpcError> {
    let mut header = [0_u8; HEADER_LEN];
    r.read_exact(&mut header)?;
    let len = parse_header(header)?;
    let mut payload = vec![0_u8; len];
    r.read_exact(&mut payload)?;
    Ok(payload)
}

pub fn write_frame<W: Write, T: Serialize>(w: &mut W, envelope: &Envelope<T>) -> Result<(), IpcError> {
    let frame = encode_frame(envelope)?;
    w.write_all(&frame)?;
    w.flush()?;
    Ok(())
}

/// Sends one request and reads the response.
pub fn call<S: Read + Write>(stream: &mut S, request_id: u32, request: Request) -> Result<Response, IpcError> {
    request.validate()?;
    write_frame(stream, &Envelope { version: PROTOCOL_VERSION, request_id, body: request })?;
    let payload = read_frame(stream)?;
    Ok(decode_payload::<Response>(&payload)?.body)
}

/// Serves one request on a connected stream. Malformed or unsupported
/// requests get an error response; privileged requests from callers that
/// are not authorized get `AccessDenied` and never reach `handler`.
pub fn serve_one<S: Read + Write>(
    stream: &mut S,
    caller_authorized: impl FnOnce() -> bool,
    handler: impl FnOnce(Request) -> Response,
) -> Result<(), IpcError> {
    let payload = read_frame(stream)?;
    let (request_id, body) = match decode_request(&payload) {
        Ok(env) => {
            let response = if env.body.is_privileged() && !caller_authorized() {
                Response::Error {
                    code: ErrorCode::AccessDenied,
                    message: "this request needs an administrator (elevated) caller".into(),
                }
            } else {
                handler(env.body)
            };
            (env.request_id, response)
        }
        Err(ProtocolError::UnsupportedVersion(v)) => (
            0,
            Response::Error { code: ErrorCode::UnsupportedVersion, message: format!("protocol version {v} is not supported") },
        ),
        Err(e) => (0, Response::Error { code: ErrorCode::BadRequest, message: e.to_string() }),
    };
    write_frame(stream, &Envelope { version: PROTOCOL_VERSION, request_id, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: Request) -> Envelope<Request> {
        Envelope {
            version: PROTOCOL_VERSION,
            request_id: 7,
            body,
        }
    }

    fn payload_of(frame: &[u8]) -> &[u8] {
        &frame[HEADER_LEN..]
    }

    #[test]
    fn request_round_trips() {
        let original = request(Request::SetMonitoringPaused { paused: true });
        let frame = encode_frame(&original).unwrap();
        let mut header = [0_u8; HEADER_LEN];
        header.copy_from_slice(&frame[..HEADER_LEN]);
        assert_eq!(parse_header(header).unwrap(), frame.len() - HEADER_LEN);
        assert_eq!(decode_request(payload_of(&frame)).unwrap(), original);
    }

    #[test]
    fn response_round_trips() {
        let original = Envelope {
            version: PROTOCOL_VERSION,
            request_id: 1,
            body: Response::Error {
                code: ErrorCode::AccessDenied,
                message: "denied".into(),
            },
        };
        let frame = encode_frame(&original).unwrap();
        assert_eq!(decode_payload::<Response>(payload_of(&frame)).unwrap(), original);
    }

    #[test]
    fn oversized_and_empty_headers_are_rejected() {
        let too_big = u32::try_from(MAX_FRAME_BYTES + 1).unwrap().to_le_bytes();
        assert!(matches!(parse_header(too_big), Err(ProtocolError::FrameTooLarge(_))));
        assert_eq!(parse_header([0; 4]), Err(ProtocolError::EmptyFrame));
    }

    #[test]
    fn wrong_version_is_rejected_before_body_parsing() {
        let p = br#"{"version":99,"request_id":1,"body":{"type":"from_the_future"}}"#;
        assert_eq!(decode_request(p), Err(ProtocolError::UnsupportedVersion(99)));
    }

    #[test]
    fn unknown_request_type_is_malformed() {
        let p = br#"{"version":1,"request_id":1,"body":{"type":"format_disk"}}"#;
        assert!(matches!(decode_request(p), Err(ProtocolError::Malformed(_))));
    }

    #[test]
    fn unknown_envelope_field_is_malformed() {
        let p = br#"{"version":1,"request_id":1,"body":{"type":"get_status"},"admin":true}"#;
        assert!(matches!(decode_request(p), Err(ProtocolError::Malformed(_))));
    }

    #[test]
    fn non_json_is_malformed() {
        assert!(matches!(decode_request(b"\xff\xfe"), Err(ProtocolError::Malformed(_))));
    }

    #[test]
    fn invalid_fields_are_rejected() {
        let bad_id = encode_frame(&request(Request::RequestAnalysis { incident_id: 0 })).unwrap();
        assert!(matches!(decode_request(payload_of(&bad_id)), Err(ProtocolError::InvalidField(_))));

        let huge = "x".repeat(MAX_CONFIG_TOML_BYTES + 1);
        let bad_cfg = encode_frame(&request(Request::ApplyConfig { toml: huge })).unwrap();
        assert!(matches!(decode_request(payload_of(&bad_cfg)), Err(ProtocolError::InvalidField(_))));
    }

    /// In-memory duplex stream: reads from `input`, collects writes.
    struct Duplex {
        input: std::io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn serve(input: Vec<u8>, authorized: bool) -> Response {
        let mut d = Duplex { input: std::io::Cursor::new(input), output: Vec::new() };
        serve_one(&mut d, || authorized, |r| match r {
            Request::GetStatus => Response::Ack,
            _ => Response::Metrics(LatestMetrics::default()),
        })
        .unwrap();
        let mut out = std::io::Cursor::new(d.output);
        decode_payload::<Response>(&read_frame(&mut out).unwrap()).unwrap().body
    }

    #[test]
    fn server_answers_and_authorizes() {
        assert_eq!(serve(encode_frame(&request(Request::GetStatus)).unwrap(), false), Response::Ack);
        let privileged = encode_frame(&request(Request::SetMonitoringPaused { paused: true })).unwrap();
        assert!(matches!(serve(privileged.clone(), false), Response::Error { code: ErrorCode::AccessDenied, .. }));
        assert!(matches!(serve(privileged, true), Response::Metrics(_)));
    }

    #[test]
    fn server_rejects_malformed_and_future_frames() {
        let mut bad = 10u32.to_le_bytes().to_vec();
        bad.extend_from_slice(b"not json!!");
        assert!(matches!(serve(bad, true), Response::Error { code: ErrorCode::BadRequest, .. }));
        let p = br#"{"version":99,"request_id":1,"body":{"type":"get_status"}}"#;
        let mut future = (p.len() as u32).to_le_bytes().to_vec();
        future.extend_from_slice(p);
        assert!(matches!(serve(future, true), Response::Error { code: ErrorCode::UnsupportedVersion, .. }));
    }

    #[test]
    fn oversized_frame_is_refused_before_reading() {
        let mut d = Duplex { input: std::io::Cursor::new(u32::MAX.to_le_bytes().to_vec()), output: Vec::new() };
        assert!(matches!(serve_one(&mut d, || true, |_| Response::Ack), Err(IpcError::Protocol(ProtocolError::FrameTooLarge(_)))));
        assert!(d.output.is_empty());
    }

    #[test]
    fn privilege_classification() {
        assert!(!Request::GetStatus.is_privileged());
        assert!(!Request::GetLatestMetrics.is_privileged());
        assert!(Request::SetMonitoringPaused { paused: false }.is_privileged());
        assert!(Request::ApplyConfig { toml: String::new() }.is_privileged());
        assert!(Request::RequestAnalysis { incident_id: 1 }.is_privileged());
    }
}
