use serde::{Deserialize, Serialize};

/// Plugin-specific settings loaded from the plugin's own YAML configuration
/// file (`plugins/Additional_Plugin.yaml`, `plugins/additional-plugin.yaml`
/// or `plugins/additional_plugin.yaml`). Settings can change without
/// recompilation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdditionalConfig {
    /// Number of trailing candles used for feature and target computation.
    pub ohlcv_len: usize,

    // --- Target shaping parameters (formerly hard-coded constants) ---
    /// Threshold for `drawdown_probability`.
    pub drawdown_threshold: f64,
    /// Sigma multiplier for `tail_event_probability`.
    pub tail_event_k: f64,
    /// Multiplier for `volatility_spike_probability`.
    pub volatility_spike_k: f64,
    /// Fraction of current volume for `liquidity_drop_probability`.
    pub liquidity_drop_k: f64,
    /// Risk threshold switching `action_type` to zero.
    pub action_risk_threshold: f64,
    /// Base value for `position_size`.
    pub base_position_size: f64,
    /// Relative movement boundary between buy/sell/hold actions.
    pub action_move_threshold: f64,
}

impl Default for AdditionalConfig {
    fn default() -> Self {
        Self {
            ohlcv_len: 48,
            drawdown_threshold: 0.02,
            tail_event_k: 2.0,
            volatility_spike_k: 1.5,
            liquidity_drop_k: 0.5,
            action_risk_threshold: 0.05,
            base_position_size: 1.0,
            action_move_threshold: 0.001,
        }
    }
}
