//! Two-stage network reachability probe matching `NetworkStatusRepository.kt`.

use std::sync::Arc;
use std::time::Duration;

use nuvio_core::build_http_client;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::endpoint::SupabaseEndpointConfig;

pub const REQUEST_TIMEOUT_MS: u64 = 4_500;
pub const FOREGROUND_REFRESH_DELAY_MS: u64 = 6_000;
pub const FOREGROUND_FAILURE_CONFIRM_DELAY_MS: u64 = 2_000;

pub const PUBLIC_PROBE_PRIMARY: &str = "https://www.gstatic.com/generate_204";
pub const PUBLIC_PROBE_FALLBACK: &str = "https://cloudflare.com/cdn-cgi/trace";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NetworkCondition {
    #[default]
    Unknown,
    Checking,
    Online,
    NoInternet,
    ServersUnreachable,
}

impl NetworkCondition {
    pub fn is_online(self) -> bool {
        self == Self::Online
    }

    pub fn is_offline_like(self) -> bool {
        matches!(self, Self::NoInternet | Self::ServersUnreachable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkProbeConfig {
    pub primary_internet_url: String,
    pub fallback_internet_url: String,
    pub request_timeout: Duration,
    pub confirm_failure_delay: Duration,
}

impl Default for NetworkProbeConfig {
    fn default() -> Self {
        Self {
            primary_internet_url: PUBLIC_PROBE_PRIMARY.to_owned(),
            fallback_internet_url: PUBLIC_PROBE_FALLBACK.to_owned(),
            request_timeout: Duration::from_millis(REQUEST_TIMEOUT_MS),
            confirm_failure_delay: Duration::from_millis(FOREGROUND_FAILURE_CONFIRM_DELAY_MS),
        }
    }
}

pub struct NetworkStatusService {
    http: Client,
    config: NetworkProbeConfig,
    tx: watch::Sender<NetworkCondition>,
    rx: watch::Receiver<NetworkCondition>,
}

impl NetworkStatusService {
    pub fn new(config: NetworkProbeConfig) -> Result<Arc<Self>, nuvio_core::AppError> {
        let http = build_http_client(false, config.request_timeout)?;
        Ok(Self::with_http_client(http, config))
    }

    pub fn with_http_client(http: Client, config: NetworkProbeConfig) -> Arc<Self> {
        let (tx, rx) = watch::channel(NetworkCondition::Unknown);
        Arc::new(Self {
            http,
            config,
            tx,
            rx,
        })
    }

    pub fn condition(&self) -> NetworkCondition {
        *self.rx.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<NetworkCondition> {
        self.rx.clone()
    }

    pub async fn refresh(
        &self,
        endpoints: &SupabaseEndpointConfig,
        publishable_key: &str,
        confirm_failures: bool,
    ) -> NetworkCondition {
        let previous = self.condition();
        if previous == NetworkCondition::Unknown {
            let _ = self.tx.send(NetworkCondition::Checking);
        }

        let mut next = self.probe_condition(endpoints, publishable_key).await;
        if confirm_failures && previous == NetworkCondition::Online && next.is_offline_like() {
            tokio::time::sleep(self.config.confirm_failure_delay).await;
            next = self.probe_condition(endpoints, publishable_key).await;
        }

        let _ = self.tx.send(next);
        next
    }

    pub async fn probe_condition(
        &self,
        endpoints: &SupabaseEndpointConfig,
        publishable_key: &str,
    ) -> NetworkCondition {
        if !self.probe_public_internet().await {
            return NetworkCondition::NoInternet;
        }
        let rest_urls = endpoints.rest_endpoint_urls();
        let mut reachable = false;
        for url in rest_urls {
            if self.probe_reachable(&url, Some(publishable_key)).await {
                reachable = true;
                break;
            }
        }
        if reachable {
            NetworkCondition::Online
        } else {
            NetworkCondition::ServersUnreachable
        }
    }

    async fn probe_public_internet(&self) -> bool {
        self.probe_reachable(&self.config.primary_internet_url, None)
            .await
            || self
                .probe_reachable(&self.config.fallback_internet_url, None)
                .await
    }

    async fn probe_reachable(&self, url: &str, api_key: Option<&str>) -> bool {
        if url.trim().is_empty() {
            return false;
        }
        let mut req = self.http.get(url);
        if let Some(key) = api_key
            && !key.trim().is_empty()
        {
            req = req.header("apikey", key);
        }
        match tokio::time::timeout(self.config.request_timeout, req.send()).await {
            Ok(Ok(resp)) => (100..=599).contains(&resp.status().as_u16()),
            _ => false,
        }
    }
}
