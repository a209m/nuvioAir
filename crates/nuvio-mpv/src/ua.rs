use std::collections::VecDeque;

use nuvio_core::is_loopback_host;

pub const CHROME_133_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36";
pub const NUVIO_PLAYER_UA: &str = "NuvioPlayer/1.0";
pub const UA_LRU_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision {
    RetryWith(String),
    DoNotRetry,
}

/// Manages default Chrome 133 -> `NuvioPlayer/1.0` single-retry on HTTP 403/428 with 64-entry non-loopback LRU.
#[derive(Debug, Default)]
pub struct DesktopPlaybackUserAgent {
    fallback_hosts: VecDeque<String>,
}

impl DesktopPlaybackUserAgent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn initial_user_agent(&mut self, host: Option<&str>, explicit_ua: Option<&str>) -> String {
        if let Some(ua) = explicit_ua.map(str::trim).filter(|s| !s.is_empty()) {
            return ua.to_owned();
        }
        if let Some(h) = normalize_host(host) {
            if let Some(pos) = self.fallback_hosts.iter().position(|item| item == &h) {
                self.fallback_hosts.remove(pos);
                self.fallback_hosts.push_back(h);
                return NUVIO_PLAYER_UA.to_owned();
            }
        }
        CHROME_133_UA.to_owned()
    }

    pub fn on_http_error(
        &mut self,
        status: u16,
        current_ua: &str,
        already_retried: bool,
    ) -> RetryDecision {
        if already_retried || (status != 403 && status != 428) {
            return RetryDecision::DoNotRetry;
        }
        let next = if current_ua == NUVIO_PLAYER_UA {
            CHROME_133_UA
        } else {
            NUVIO_PLAYER_UA
        };
        RetryDecision::RetryWith(next.to_owned())
    }

    pub fn remember_fallback_success(&mut self, host: Option<&str>, succeeded_ua: &str) {
        if succeeded_ua != NUVIO_PLAYER_UA {
            return;
        }
        let Some(h) = normalize_host(host) else {
            return;
        };
        if is_loopback_host(&h) {
            return;
        }
        if let Some(pos) = self.fallback_hosts.iter().position(|item| item == &h) {
            self.fallback_hosts.remove(pos);
        }
        while self.fallback_hosts.len() >= UA_LRU_CAPACITY {
            self.fallback_hosts.pop_front();
        }
        self.fallback_hosts.push_back(h);
    }

    pub fn cached_len(&self) -> usize {
        self.fallback_hosts.len()
    }
}

fn normalize_host(host: Option<&str>) -> Option<String> {
    let h = host?.trim().to_ascii_lowercase();
    (!h.is_empty()).then_some(h)
}
