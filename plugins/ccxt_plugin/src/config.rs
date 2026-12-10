use serde::{Deserialize, Serialize};

/// Plugin-specific settings loaded from the plugin's own YAML configuration
/// file (`plugins/CCXT_Plugin.yaml`, `plugins/ccxt-plugin.yaml` or
/// `plugins/ccxt_plugin.yaml`). Settings can change without recompilation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CcxtConfig {
    /// Exchange identifier understood by the ccxt service (e.g. `binance`).
    pub main_exchange: String,
    /// Addresses of ccxt service instances, tried in order.
    pub servers: Vec<String>,
    /// Candle count used when a request does not specify one.
    pub default_limit: usize,
    /// Upper bound accepted for explicit requests.
    pub max_limit: usize,
    /// Per-request HTTP timeout in seconds.
    pub request_timeout_secs: u64,
}

impl Default for CcxtConfig {
    fn default() -> Self {
        Self {
            main_exchange: "binance".to_string(),
            servers: vec!["127.0.0.1:3737".to_string()],
            default_limit: 100,
            max_limit: 5000,
            request_timeout_secs: 30,
        }
    }
}

const QUOTES: [&str; 10] = [
    "USDT", "USDC", "BUSD", "DAI", "BTC", "ETH", "BNB", "EUR", "USD", "TRY",
];

impl CcxtConfig {
    /// Converts a compact symbol (`BTCUSDT`) into the pair notation expected
    /// by most exchanges (`BTC/USDT`).
    pub fn parse_symbol(&self, symbol: &str) -> Option<String> {
        let exchange = self.main_exchange.to_lowercase();

        match exchange.as_str() {
            "mexc" | "bybit" | "bitget" | "bingx" => Some(symbol.to_string()),
            _ => {
                for quote in QUOTES {
                    if let Some(base) = symbol.strip_suffix(quote)
                        && !base.is_empty()
                    {
                        return Some(format!("{}/{}", base, quote));
                    }
                }
                None
            }
        }
    }
}