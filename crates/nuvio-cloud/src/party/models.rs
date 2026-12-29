//! Watch Party domain models, constants, room-code helpers, and events.

use std::collections::BTreeMap;
use std::fmt;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::party::chat::PartyChatMessage;
use crate::party::security::ShareableTarget;
use crate::rpc::{PartyMedia, PartyMember, PartyPlayback, PartySnapshot};

/// Length of a Watch Party room code.
pub const PARTY_CODE_LENGTH: usize = 6;
/// Unambiguous 32-char alphabet (excludes `0`, `O`, `1`, `I`).
pub const PARTY_CODE_ALPHABET: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// Default max members per Watch Party room.
pub const DEFAULT_MAX_PARTY_MEMBERS: i32 = 3;
/// Room heartbeat RPC interval (`2m`).
pub const HEARTBEAT_INTERVAL_MS: u64 = 120_000;
/// Debounce delay before persisting playback updates via `watch_party_update` (`1.5s`).
pub const PLAYBACK_UPDATE_DEBOUNCE_MS: u64 = 1_500;
pub const PARTY_DISPLAY_NAME_MAX_CHARS: usize = 40;
pub const PARTY_MEDIA_DESCRIPTION_MAX_CHARS: usize = 600;
pub const PARTY_AVATAR_URL_MAX_LEN: usize = 512;
pub const DEFAULT_PARTY_NAME: &str = "Nuvio";

/// Uppercases `input` and strips characters outside [`PARTY_CODE_ALPHABET`].
pub fn normalize_party_code(input: &str) -> String {
    input
        .chars()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| PARTY_CODE_ALPHABET.contains(*c))
        .collect()
}

/// Validates that `input` (ignoring whitespace and hyphens) is exactly 6 characters
/// drawn strictly from [`PARTY_CODE_ALPHABET`] (rejecting ambiguous `0/O/1/I`).
pub fn is_valid_party_code(input: &str) -> bool {
    let compact: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    compact.len() == PARTY_CODE_LENGTH && compact.chars().all(|c| PARTY_CODE_ALPHABET.contains(c))
}

/// Formats a 6-character code as `ABC DEF`.
pub fn format_party_code(code: &str) -> String {
    let normalized = normalize_party_code(code);
    if normalized.len() == PARTY_CODE_LENGTH {
        format!("{} {}", &normalized[..3], &normalized[3..])
    } else {
        normalized
    }
}

/// Generates a random 6-character room code from [`PARTY_CODE_ALPHABET`].
pub fn generate_party_code() -> String {
    let alphabet = PARTY_CODE_ALPHABET.as_bytes();
    let mut rng = rand::thread_rng();
    (0..PARTY_CODE_LENGTH)
        .map(|_| alphabet[rng.gen_range(0..alphabet.len())] as char)
        .collect()
}

/// Builds the Watch Party invite URL matching upstream (`nuvio://party/<code>` on custom servers).
pub fn party_invite_link(code: &str, is_custom_server: bool) -> String {
    let normalized = normalize_party_code(code);
    if is_custom_server {
        format!("nuvio://party/{normalized}")
    } else {
        format!("https://nuvio.tv/party/{normalized}")
    }
}

/// Canonical Watch Party media identity key (`meta_type|meta_id|season|episode`).
pub fn party_media_key(
    meta_type: &str,
    meta_id: &str,
    season: Option<i32>,
    episode: Option<i32>,
) -> String {
    format!(
        "{}|{}|{}|{}",
        meta_type.to_ascii_lowercase(),
        meta_id,
        season.map(|s| s.to_string()).unwrap_or_default(),
        episode.map(|e| e.to_string()).unwrap_or_default(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartyMemberStatus {
    #[default]
    Browsing,
    Loading,
    Buffering,
    Ready,
    Behind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyPresence {
    pub member_id: String,
    #[serde(default)]
    pub status: PartyMemberStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyError {
    NotFound,
    Full,
    Removed,
    Ended,
    RateLimited,
    SignInRequired,
    Unavailable,
    InvalidCode,
    Network,
}

impl PartyError {
    pub fn from_code(code: Option<&str>) -> Option<Self> {
        match code {
            None => None,
            Some("party_not_found") => Some(Self::NotFound),
            Some("party_full") => Some(Self::Full),
            Some("removed" | "not_member") => Some(Self::Removed),
            Some("party_ended") => Some(Self::Ended),
            Some("rate_limited") => Some(Self::RateLimited),
            Some("unavailable") => Some(Self::Unavailable),
            Some(_) => Some(Self::Network),
        }
    }
}

impl fmt::Display for PartyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "party not found"),
            Self::Full => write!(f, "party is full"),
            Self::Removed => write!(f, "removed from party"),
            Self::Ended => write!(f, "party ended"),
            Self::RateLimited => write!(f, "rate limited"),
            Self::SignInRequired => write!(f, "sign in required"),
            Self::Unavailable => write!(f, "watch party unavailable"),
            Self::InvalidCode => write!(f, "invalid party code"),
            Self::Network => write!(f, "network error"),
        }
    }
}

impl std::error::Error for PartyError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveParty {
    pub id: String,
    pub code: String,
    pub member_id: String,
    pub host_member_id: Option<String>,
    pub members: Vec<PartyMember>,
    pub presence: BTreeMap<String, PartyPresence>,
    pub media: PartyMedia,
    pub max_members: i32,
    pub connected: bool,
    pub host_only: bool,
    pub sharing: bool,
}

impl ActiveParty {
    pub fn is_host(&self) -> bool {
        self.host_member_id.as_deref() == Some(self.member_id.as_str())
    }

    pub fn can_control(&self) -> bool {
        !self.host_only || self.is_host()
    }

    pub fn can_end(&self) -> bool {
        self.is_host() && self.members.len() > 1
    }

    pub fn media_key(&self) -> String {
        party_media_key(
            &self.media.meta_type,
            &self.media.meta_id,
            self.media.season,
            self.media.episode,
        )
    }

    pub fn member(&self, id: &str) -> Option<&PartyMember> {
        self.members.iter().find(|m| m.id == id)
    }

    pub fn from_snapshot(snapshot: &PartySnapshot) -> Option<Self> {
        let info = snapshot.party.as_ref()?;
        let self_id = snapshot.member_id.as_ref()?;
        Some(Self {
            id: info.id.clone(),
            code: info.code.clone(),
            member_id: self_id.clone(),
            host_member_id: info.host_member_id.clone(),
            members: snapshot.members.clone(),
            presence: BTreeMap::new(),
            media: info.media.clone(),
            max_members: if info.max_members > 0 {
                info.max_members
            } else {
                DEFAULT_MAX_PARTY_MEMBERS
            },
            connected: false,
            host_only: info.host_only,
            sharing: false,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartyUiState {
    pub party: Option<ActiveParty>,
    pub busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyAction {
    Paused,
    Resumed,
    Seeked,
    Speed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartyNotice {
    pub name: String,
    pub action: PartyAction,
    pub position_ms: i64,
    pub rate: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PartyEvent {
    MemberJoined { name: String },
    MemberLeft { name: String },
    Removed,
    Ended,
    MediaChanged { media: PartyMedia },
    ControlChanged { host_only: bool },
    StreamChanged { stream: Option<ShareableTarget> },
    ChatReceived { message: PartyChatMessage },
    PlaybackChanged {
        playback: PartyPlayback,
        notice: Option<PartyNotice>,
    },
    ConnectionChanged { connected: bool },
    PresenceChanged,
}
