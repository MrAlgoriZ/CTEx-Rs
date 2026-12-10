use ctex_plugin_api::CandleRecord;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

use crate::config::CcxtConfig;

#[derive(Debug, Deserialize)]
struct ApiResponse {
    success: bool,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    message: Option<String>,
}

/// A ccxt service instance with lightweight health/load bookkeeping.
#[derive(Debug)]
struct Server {
    address: String,
    active: bool,
    workload: u64,
}

pub struct CcxtClient {
    config: CcxtConfig,
    servers: Vec<Server>,
}

impl CcxtClient {
    pub fn new(config: CcxtConfig) -> Self {
        let servers = config
            .servers
            .iter()
            .map(|address| Server {
                address: address.clone(),
                active: true,
                workload: 0,
            })
            .collect();

        Self { config, servers }
    }

    pub fn default_limit(&self) -> usize {
        self.config.default_limit
    }

    pub fn max_limit(&self) -> usize {
        self.config.max_limit
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.request_timeout_secs.max(1))
    }

    fn priority(&self) -> Result<usize, String> {
        let candidates: Vec<(usize, &Server)> = self
            .servers
            .iter()
            .enumerate()
            .filter(|(_, server)| server.active)
            .collect();

        if candidates.is_empty() {
            return Err("no active ccxt servers available".into());
        }

        Ok(candidates
            .into_iter()
            .min_by_key(|(_, server)| server.workload)
            .map(|(index, _)| index)
            .expect("candidates is non-empty"))
    }

    fn mark_inactive(&mut self, index: usize) {
        if let Some(server) = self.servers.get_mut(index) {
            server.active = false;
        }
    }

    fn next_server(&mut self, failed: Option<usize>) -> Result<usize, String> {
        if let Some(index) = failed {
            self.mark_inactive(index);
        }
        self.priority()
    }

    fn post(&self, server: &str, path: &str, payload: &Value) -> Result<ApiResponse, String> {
        let url = format!("http://{server}{path}");
        let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;

        let response = ureq::post(&url)
            .timeout(self.timeout())
            .set("Content-Type", "application/json")
            .send_string(&body)
            .map_err(|e| format!("{url}: {e}"))?;

        let parsed: ApiResponse = response
            .into_json::<ApiResponse>()
            .map_err(|e| format!("malformed response from {url}: {e}"))?;

        Ok(parsed)
    }

    /// Fetches raw OHLCV records (oldest first) for `symbol`/`timeframe`.
    pub fn fetch_candles(&mut self, symbol: &str, timeframe: &str, limit: usize) -> Result<Vec<CandleRecord>, String> {
        let mut attempt = 0;

        loop {
            let index = match attempt {
                0 => self.priority()?,
                _ => self.next_server(None)?,
            };
            attempt += 1;

            let payload = json!({
                "exchange_name": self.config.main_exchange,
                "symbol": self.config.parse_symbol(symbol).ok_or_else(|| format!("cannot parse symbol '{symbol}'"))?,
                "timeframe": timeframe,
                "limit": limit,
            });

            let response = match self.post(&self.servers[index].address, "/exchange/fetch/ohlcv", &payload) {
                Ok(response) => response,
                Err(error) => {
                    self.mark_inactive(index);
                    if attempt > self.servers.len() {
                        return Err(error);
                    }
                    continue;
                }
            };

            self.servers[index].workload = self.servers[index].workload.saturating_add(limit as u64);

            if !response.success {
                return Err(response.message.unwrap_or_else(|| "ohlcv request rejected".into()));
            }

            let raw = response.data.ok_or("ohlcv response contains no data")?;
            let rows = raw.as_array().ok_or("ohlcv data is not an array")?;

            let candles = rows
                .iter()
                .map(|row| {
                    let row = row.as_array().ok_or("ohlcv item is not an array")?;
                    if row.len() < 6 {
                        return Err("ohlcv item has less than 6 elements".into());
                    }

                    Ok(CandleRecord {
                        timestamp: row[0].as_u64(),
                        open: row[1].as_f64().ok_or("open is not a number")?,
                        high: row[2].as_f64().ok_or("high is not a number")?,
                        low: row[3].as_f64().ok_or("low is not a number")?,
                        close: row[4].as_f64().ok_or("close is not a number")?,
                        volume: row[5].as_f64().ok_or("volume is not a number")?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;

            return Ok(candles);
        }
    }

    /// Validates that the exchange knows the given symbol.
    pub fn check_symbol(&mut self, symbol: &str) -> Result<(), String> {
        let mut attempt = 0;

        loop {
            let index = match attempt {
                0 => self.priority()?,
                _ => self.next_server(None)?,
            };
            attempt += 1;

            let payload = json!({
                "exchange_name": self.config.main_exchange,
                "symbol": self.config.parse_symbol(symbol).ok_or_else(|| format!("cannot parse symbol '{symbol}'"))?,
            });

            let response = match self.post(&self.servers[index].address, "/exchange/fetch/ticker", &payload) {
                Ok(response) => response,
                Err(error) => {
                    self.mark_inactive(index);
                    if attempt > self.servers.len() {
                        return Err(error);
                    }
                    continue;
                }
            };

            if !response.success || response.data.is_none() {
                return Err(response
                    .message
                    .unwrap_or_else(|| format!("symbol '{symbol}' is not available")));
            }

            return Ok(());
        }
    }

    /// Re-probes previously inactive servers so temporary outages recover.
    pub fn refresh_servers(&mut self) {
        for server in &mut self.servers {
            server.active = ureq::get(&format!("http://{}/", server.address))
                .timeout(Duration::from_secs(2))
                .call()
                .is_ok();
        }
    }
}

