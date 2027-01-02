//! Watch Party chat: 500-char cap, 100 fetch, 200-message ring, 20-char `client_id` dedup,
//! and upstream-compatible URL-safe Base64 `partyChatSend:<b64>` codec.
//!
//! Zero reactions or emoji-picker data models (1:1 upstream parity).

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::rpc::{PartyChatPayload, PartyMember};

/// Maximum chat message length in Unicode scalar values.
pub const MAX_CHAT_CHARS: usize = 500;
/// History page size per `watch_party_list_messages` fetch.
pub const CHAT_FETCH_LIMIT: usize = 100;
/// In-memory message ring cap.
pub const CHAT_MAX_HISTORY: usize = 200;
/// Length of retry-deduplication `client_id`.
pub const CHAT_CLIENT_ID_LEN: usize = 20;
/// Alphanumeric alphabet for generating `client_id`.
pub const CHAT_CLIENT_ID_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// Upstream WebView IPC prefix for sending Watch Party chat messages.
pub const CHAT_SEND_EVENT_PREFIX: &str = "partyChatSend:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartyChatStatus {
    #[default]
    Sent,
    Sending,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyChatMessage {
    pub key: String,
    pub id: Option<i64>,
    pub member_id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub avatar_color: Option<String>,
    pub body: String,
    pub sent_at: i64,
    pub mine: bool,
    pub client_id: Option<String>,
    pub status: PartyChatStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartyChatMerge {
    pub messages: Vec<PartyChatMessage>,
    pub added: Vec<PartyChatMessage>,
}

/// Trims whitespace and truncates to [`MAX_CHAT_CHARS`] Unicode scalar values.
/// Returns `None` if empty after trimming.
pub fn sanitize_chat_body(text: &str) -> Option<String> {
    let body: String = text.trim().chars().take(MAX_CHAT_CHARS).collect();
    if body.is_empty() { None } else { Some(body) }
}

/// Generates a random 20-character alphanumeric `client_id`.
pub fn generate_client_id() -> String {
    let mut rng = rand::thread_rng();
    (0..CHAT_CLIENT_ID_LEN)
        .map(|_| CHAT_CLIENT_ID_ALPHABET[rng.gen_range(0..CHAT_CLIENT_ID_ALPHABET.len())] as char)
        .collect()
}

/// Encodes a chat message using upstream unpadded URL-safe Base64 (`partyChatSend:<b64>`).
pub fn encode_party_chat_send(text: &str) -> String {
    let encoded = URL_SAFE_NO_PAD.encode(text.as_bytes());
    format!("{CHAT_SEND_EVENT_PREFIX}{encoded}")
}

/// Decodes an upstream `partyChatSend:<b64>` event (accepts unpadded or padded URL-safe Base64).
pub fn decode_party_chat_send(event: &str) -> Option<String> {
    let payload = event.strip_prefix(CHAT_SEND_EVENT_PREFIX)?;
    let unpadded = payload.trim_end_matches('=');
    let bytes = URL_SAFE_NO_PAD.decode(unpadded).ok()?;
    String::from_utf8(bytes).ok()
}

/// Merges incoming confirmed chat payloads into `current`, deduplicating by server `id`
/// and by 20-char `client_id` for optimistic/retried own messages, capped at `limit`.
pub fn merge_party_chat(
    current: &[PartyChatMessage],
    incoming: Vec<PartyChatMessage>,
    replace_older: bool,
    limit: usize,
) -> PartyChatMerge {
    let oldest_incoming = incoming.iter().filter_map(|m| m.id).min();
    let base: Vec<PartyChatMessage> = match (replace_older, oldest_incoming) {
        (true, Some(oldest)) => current
            .iter()
            .filter(|m| m.id.is_none_or(|id| id >= oldest))
            .cloned()
            .collect(),
        _ => current.to_vec(),
    };

    let mut confirmed: BTreeMap<i64, PartyChatMessage> = BTreeMap::new();
    let mut pending: Vec<PartyChatMessage> = Vec::new();
    for msg in base {
        if let Some(id) = msg.id {
            confirmed.insert(id, msg);
        } else if !pending.iter().any(|p| p.key == msg.key) {
            pending.push(msg);
        }
    }

    let mut sorted_incoming = incoming;
    sorted_incoming.sort_by_key(|m| m.id.unwrap_or(i64::MAX));

    let mut added = Vec::new();
    for msg in sorted_incoming {
        let Some(id) = msg.id else {
            continue;
        };
        if confirmed.contains_key(&id) {
            continue;
        }
        let matching_pending_idx = msg.client_id.as_deref().and_then(|cid| {
            pending.iter().position(|p| {
                p.member_id == msg.member_id
                    && (p.key == cid || p.client_id.as_deref() == Some(cid))
            })
        });
        if let Some(idx) = matching_pending_idx {
            let local = pending.remove(idx);
            let mut merged_msg = msg;
            merged_msg.key = local.key;
            confirmed.insert(id, merged_msg);
        } else {
            let existing_confirmed_cid = msg.client_id.as_deref().is_some_and(|cid| {
                confirmed
                    .values()
                    .any(|c| c.member_id == msg.member_id && c.client_id.as_deref() == Some(cid))
            });
            if existing_confirmed_cid {
                continue;
            }
            added.push(msg.clone());
            confirmed.insert(id, msg);
        }
    }

    let mut merged: Vec<PartyChatMessage> = confirmed.into_values().collect();
    merged.extend(pending);
    if merged.len() > limit {
        let drain_count = merged.len() - limit;
        merged.drain(..drain_count);
    }
    PartyChatMerge {
        messages: merged,
        added,
    }
}

/// Stateful in-memory Watch Party chat buffer capped at [`CHAT_MAX_HISTORY`].
#[derive(Debug, Clone, Default)]
pub struct PartyChatStore {
    messages: Vec<PartyChatMessage>,
    own_member_ids: BTreeSet<String>,
    unread: usize,
    open: bool,
    loaded: bool,
}

impl PartyChatStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn messages(&self) -> &[PartyChatMessage] {
        &self.messages
    }

    pub fn unread(&self) -> usize {
        self.unread
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn mark_loaded(&mut self) {
        self.loaded = true;
    }

    pub fn register_own_member(&mut self, member_id: impl Into<String>) {
        self.own_member_ids.insert(member_id.into());
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        if open {
            self.unread = 0;
        }
    }

    pub fn last_confirmed_id(&self) -> Option<i64> {
        self.messages.iter().rev().find_map(|m| m.id)
    }

    /// Creates an optimistic outgoing `Sending` message with a fresh 20-char `client_id`.
    pub fn prepare_outgoing(
        &mut self,
        member: &PartyMember,
        text: &str,
        sent_at: i64,
    ) -> Option<PartyChatMessage> {
        let client_id = generate_client_id();
        self.prepare_outgoing_with_client_id(member, text, &client_id, sent_at)
    }

    /// Retry-safe outgoing preparation reusing `client_id` without duplicate bubbles.
    pub fn prepare_outgoing_with_client_id(
        &mut self,
        member: &PartyMember,
        text: &str,
        client_id: &str,
        sent_at: i64,
    ) -> Option<PartyChatMessage> {
        let body = sanitize_chat_body(text)?;
        if let Some(existing) = self
            .messages
            .iter_mut()
            .find(|m| m.key == client_id || m.client_id.as_deref() == Some(client_id))
        {
            if existing.id.is_none() {
                existing.status = PartyChatStatus::Sending;
            }
            return Some(existing.clone());
        }
        let message = PartyChatMessage {
            key: client_id.to_owned(),
            id: None,
            member_id: member.id.clone(),
            name: member.display_name.clone(),
            avatar_url: member.avatar_url.clone(),
            avatar_color: member.avatar_color.clone(),
            body,
            sent_at,
            mine: true,
            client_id: Some(client_id.to_owned()),
            status: PartyChatStatus::Sending,
        };
        self.messages.push(message.clone());
        if self.messages.len() > CHAT_MAX_HISTORY {
            let drain_count = self.messages.len() - CHAT_MAX_HISTORY;
            self.messages.drain(..drain_count);
        }
        Some(message)
    }

    pub fn mark_failed(&mut self, key: &str) {
        if let Some(msg) = self
            .messages
            .iter_mut()
            .find(|m| m.key == key && m.id.is_none())
        {
            msg.status = PartyChatStatus::Failed;
        }
    }

    pub fn prepare_retry(&mut self, key: &str) -> Option<PartyChatMessage> {
        let msg = self
            .messages
            .iter_mut()
            .find(|m| m.key == key && m.id.is_none() && m.status == PartyChatStatus::Failed)?;
        msg.status = PartyChatStatus::Sending;
        Some(msg.clone())
    }

    pub fn apply_payloads(
        &mut self,
        payloads: Vec<PartyChatPayload>,
        replace_older: bool,
        notify: bool,
    ) -> Vec<PartyChatMessage> {
        let incoming: Vec<PartyChatMessage> = payloads
            .into_iter()
            .map(|p| payload_to_message(p, &self.own_member_ids))
            .collect();
        let merge = merge_party_chat(&self.messages, incoming, replace_older, CHAT_MAX_HISTORY);
        self.messages = merge.messages;
        if notify && !self.open {
            let unread_delta = merge.added.iter().filter(|m| !m.mine).count();
            self.unread = self.unread.saturating_add(unread_delta);
        }
        merge.added
    }

    pub fn reset(&mut self) {
        self.messages.clear();
        self.own_member_ids.clear();
        self.unread = 0;
        self.open = false;
        self.loaded = false;
    }
}

fn payload_to_message(payload: PartyChatPayload, own_member_ids: &BTreeSet<String>) -> PartyChatMessage {
    let mine = payload.mine || own_member_ids.contains(&payload.member_id);
    PartyChatMessage {
        key: format!("id:{}", payload.id),
        id: Some(payload.id),
        member_id: payload.member_id,
        name: payload.name,
        avatar_url: payload.avatar_url,
        avatar_color: payload.avatar_color,
        body: payload.body,
        sent_at: payload.sent_at,
        mine,
        client_id: payload.client_id,
        status: PartyChatStatus::Sent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(
        id: Option<i64>,
        key: &str,
        member_id: &str,
        body: &str,
        client_id: Option<&str>,
        mine: bool,
    ) -> PartyChatMessage {
        PartyChatMessage {
            key: key.to_owned(),
            id,
            member_id: member_id.to_owned(),
            name: member_id.to_owned(),
            avatar_url: None,
            avatar_color: None,
            body: body.to_owned(),
            sent_at: 1000,
            mine,
            client_id: client_id.map(str::to_owned),
            status: if id.is_some() {
                PartyChatStatus::Sent
            } else {
                PartyChatStatus::Sending
            },
        }
    }

    #[test]
    fn merge_party_chat_scopes_client_id_dedup_to_member_id() {
        let pending = vec![msg(None, "cid-shared", "m-self", "mine", Some("cid-shared"), true)];
        let other_member_collision = vec![msg(
            Some(10),
            "id:10",
            "m-other",
            "from other",
            Some("cid-shared"),
            false,
        )];
        let res1 = merge_party_chat(&pending, other_member_collision, false, CHAT_MAX_HISTORY);
        assert_eq!(res1.added.len(), 1);
        assert_eq!(res1.messages.len(), 2, "other member must not hijack local pending");
        assert!(res1.messages.iter().any(|m| m.id.is_none() && m.member_id == "m-self"));

        // Own broadcast echo (mine == false, matching member_id) still replaces pending.
        let own_echo = vec![msg(
            Some(11),
            "id:11",
            "m-self",
            "mine",
            Some("cid-shared"),
            false,
        )];
        let res2 = merge_party_chat(&res1.messages, own_echo, false, CHAT_MAX_HISTORY);
        assert!(res2.added.is_empty());
        assert_eq!(res2.messages.len(), 2);
        let self_confirmed = res2
            .messages
            .iter()
            .find(|m| m.member_id == "m-self")
            .unwrap();
        assert_eq!(self_confirmed.id, Some(11));
        assert_eq!(self_confirmed.key, "cid-shared");

        // Duplicate confirmed client_id from same member is dropped; different member is kept.
        let same_member_dup = vec![msg(
            Some(12),
            "id:12",
            "m-self",
            "mine dup",
            Some("cid-shared"),
            false,
        )];
        let res3 = merge_party_chat(&res2.messages, same_member_dup, false, CHAT_MAX_HISTORY);
        assert!(res3.added.is_empty());
        assert_eq!(res3.messages.len(), 2);

        let third_member_collision = vec![msg(
            Some(13),
            "id:13",
            "m-third",
            "third",
            Some("cid-shared"),
            false,
        )];
        let res4 = merge_party_chat(&res3.messages, third_member_collision, false, CHAT_MAX_HISTORY);
        assert_eq!(res4.added.len(), 1);
        assert_eq!(res4.messages.len(), 3);
    }
}
