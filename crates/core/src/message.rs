use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

// ─── Discovery (UDP broadcast) ────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryMsg {
    pub peer_id: String,
    pub username: String,
    pub rooms: Vec<String>,
    pub tcp_port: u16,
}

// ─── Network (TCP) ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum NetworkMsg {
    Join {
        room: String,
        from: String,
        peer_id: String,
        pass_hash: String,
    },
    Welcome {
        room: String,
        members: Vec<String>,
    },
    Reject {
        reason: String,
    },
    Chat {
        room: String,
        from: String,
        timestamp: String,
        text_enc: String,
        nonce: String,
    },
    Leave {
        room: String,
        from: String,
    },
    PeerJoined {
        room: String,
        username: String,
    },
}

// ─── UI-facing message ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ChatLine {
    pub timestamp: DateTime<Local>,
    pub from: String,
    pub text: String,
    pub is_system: bool,
}

impl ChatLine {
    pub fn system(text: impl Into<String>) -> Self {
        ChatLine {
            timestamp: Local::now(),
            from: String::from("system"),
            text: text.into(),
            is_system: true,
        }
    }

    pub fn chat(from: impl Into<String>, text: impl Into<String>, ts: DateTime<Local>) -> Self {
        ChatLine {
            timestamp: ts,
            from: from.into(),
            text: text.into(),
            is_system: false,
        }
    }
}
