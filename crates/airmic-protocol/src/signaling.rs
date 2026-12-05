use crate::audio_preset::AudioPreset;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidatePayload {
    pub candidate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdp_m_line_index: Option<u16>,
}

/// Ensures outgoing Trickle ICE candidates carry the `candidate:` prefix expected by browsers.
pub fn ensure_candidate_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("candidate:") {
        trimmed.to_string()
    } else {
        format!("candidate:{trimmed}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ClientToServerMessage {
    Auth {
        passcode: String,
    },
    Offer {
        sdp: String,
        #[serde(default)]
        preset: AudioPreset,
        #[serde(default)]
        is_test: bool,
        #[serde(default)]
        ice_restart: bool,
    },
    Candidate {
        candidate: IceCandidatePayload,
    },
    Ping,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ServerToClientMessage {
    AuthOk {
        session_id: String,
        server_version: String,
    },
    AuthError {
        reason: String,
    },
    Answer {
        sdp: String,
    },
    Candidate {
        candidate: IceCandidatePayload,
    },
    Replaced,
    Error {
        message: String,
    },
    Pong,
}
