//! Message protocol for the local named pipe.
//!
//! Frame: 4-byte little-endian payload length followed by a UTF-8 JSON
//! [`Envelope`]. Every frame is length-checked before it is read and
//! validated before it is acted on. The named-pipe transport with its
//! security descriptor comes in Phase 9 (see `docs/SECURITY.md`).

#![forbid(unsafe_code)]

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    UnsupportedVersion,
    AccessDenied,
    NotImplemented,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status(ServiceStatus),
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

    #[test]
    fn privilege_classification() {
        assert!(!Request::GetStatus.is_privileged());
        assert!(!Request::GetLatestMetrics.is_privileged());
        assert!(Request::SetMonitoringPaused { paused: false }.is_privileged());
        assert!(Request::ApplyConfig { toml: String::new() }.is_privileged());
        assert!(Request::RequestAnalysis { incident_id: 1 }.is_privileged());
    }
}
