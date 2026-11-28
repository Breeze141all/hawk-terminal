use serde::{Deserialize, Serialize};

/// Network configuration for market-data fetching.
#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Network {
    pub server_url: Option<String>,
    /// Bearer token for the market-data server.
    /// Not persisted in plaintext JSON state.
    #[serde(skip)]
    pub server_auth_token: Option<String>,
    pub trade_fetch_mode: TradeFetchMode,
    /// Explicit opt-in to accept invalid/self-signed TLS certificates (loopback only).
    #[serde(default)]
    pub allow_insecure_tls: bool,
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Network")
            .field("server_url", &self.server_url)
            .field(
                "server_auth_token",
                &self.server_auth_token.as_ref().map(|_| "<redacted>"),
            )
            .field("trade_fetch_mode", &self.trade_fetch_mode)
            .field("allow_insecure_tls", &self.allow_insecure_tls)
            .finish()
    }
}

impl Network {
    pub fn for_persistence(&self) -> Self {
        Self {
            server_url: self.server_url.clone(),
            server_auth_token: None,
            trade_fetch_mode: self.trade_fetch_mode.clone(),
            allow_insecure_tls: self.allow_insecure_tls,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum TradeFetchMode {
    #[default]
    Off,
    /// Direct exchange API only
    Exchange,
    /// Remote Arrow IPC market-data server.
    Server,
}

impl std::fmt::Display for TradeFetchMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Off => write!(f, "Off"),
            Self::Exchange => write!(f, "Exchange"),
            Self::Server => write!(f, "Server"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_network_debug_redacts_auth_token() {
        let net = Network {
            server_url: Some("https://data.example.com".to_string()),
            server_auth_token: Some("super-secret-bearer-token".to_string()),
            trade_fetch_mode: TradeFetchMode::Server,
            allow_insecure_tls: false,
        };
        let dbg = format!("{net:?}");
        assert!(!dbg.contains("super-secret-bearer-token"));
        assert!(dbg.contains("<redacted>"));
    }
}
