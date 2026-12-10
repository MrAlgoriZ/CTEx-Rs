//! Feature and target engineering moved out of the core into this plugin.
//!
//! The core collects only time-based features; everything below runs here and
//! is exposed to the system through the plugin's declared `provides` fields.

use std::collections::BTreeMap;

use crate::config::AdditionalConfig;
use crate::features::auxiliary::{safed, vwap};
use crate::features::basic::*;
use crate::features::Candle;

/// Non-target fields produced by [`collect_features`].
pub const FEATURE_FIELDS: &[&str] = &[
    "return_1",
    "return_3",
    "return_6",
    "return_12",
    "log_return_1",
    "log_return_3",
    "log_return_6",
    "log_return_12",
    "vol_rolling_3",
    "vol_rolling_6",
    "vol_rolling_12",
    "volume_change_1",
    "volume_change_3",
    "volume_change_6",
    "ema_fast",
    "ema_slow",
    "rsi_6",
    "rsi_12",
    "macd_diff",
    "bb_percent",
    "zscore",
    "mean_reversion",
    "breakout_high_12",
    "breakout_low_12",
    "breakout_high_24",
    "breakout_low_24",
    "return_1_over_vol",
    "return_6_over_vol",
    "trend_strength",
    "trend_persistence_3",
    "trend_persistence_6",
    "trend_persistence_12",
    "volatility_regime",
    "compression_ratio_6",
    "compression_ratio_12",
    "range_ratio_6",
    "range_ratio_12",
    "volume_acceleration",
    "volume_volatility_3",
    "volume_volatility_6",
    "volume_volatility_12",
    "return_autocorr_3",
    "return_autocorr_6",
    "return_autocorr_12",
    "vol_autocorr_3",
    "vol_autocorr_6",
    "vol_autocorr_12",
    "momentum_decay",
    "trend_memory_3",
    "trend_memory_6",
    "trend_memory_12",
    "downside_vol_3",
    "upside_vol_3",
    "downside_vol_6",
    "upside_vol_6",
    "skewness_returns_3",
    "kurtosis_returns_3",
    "skewness_returns_6",
    "kurtosis_returns_6",
    "tail_risk_proxy_3",
    "tail_risk_proxy_6",
    "tail_risk_proxy_12",
    "distance_to_vwap",
];

/// Target fields produced by [`collect_targets`]. These are eligible as
/// prediction targets for the model/ensemble configuration.
pub const TARGET_FIELDS: &[&str] = &[
    "future_volatility",
    "future_volume_return",
    "future_trend_strength",
    "future_range",
    "future_return_mean",
    "future_return_std",
    "future_return_skewness",
    "future_return_kurtosis",
    "risk_score",
    "drawdown_probability",
    "tail_event_probability",
    "volatility_spike_probability",
    "liquidity_drop_probability",
    "future_return",
    "action_type",
    "position_size",
];

pub fn collect_features(ohlcv: &[Candle]) -> BTreeMap<String, f64> {
    let return_1 = return_k(ohlcv, 1);
    let return_3 = return_k(ohlcv, 3);
    let return_6 = return_k(ohlcv, 6);
    let return_12 = return_k(ohlcv, 12);

    let log_return_1 = log_return_k(ohlcv, 1);
    let log_return_3 = log_return_k(ohlcv, 3);
    let log_return_6 = log_return_k(ohlcv, 6);
    let log_return_12 = log_return_k(ohlcv, 12);

    let vol_rolling_3 = vol_rolling_n(ohlcv, 3);
    let vol_rolling_6 = vol_rolling_n(ohlcv, 6);
    let vol_rolling_12 = vol_rolling_n(ohlcv, 12);

    let volume_change_1 = volume_return_k(ohlcv, 1);
    let volume_change_3 = volume_return_k(ohlcv, 3);
    let volume_change_6 = volume_return_k(ohlcv, 6);

    let ema_fast = ema(ohlcv, 6);
    let ema_slow = ema(ohlcv, 24);
    let ema_long = ema(ohlcv, 48.min(ohlcv.len()));

    let rsi_6 = rsi(ohlcv, 6);
    let rsi_12 = rsi(ohlcv, 12);

    let macd_diff = macd_diff_percent(ohlcv, ema_fast, ema_slow);
    let bb_percent = bb_percent_n(ohlcv, 24, 2.0);
    let zscore = zscore_price_n(ohlcv, 48.min(ohlcv.len()));
    let mean_reversion = mean_reversion(ohlcv);

    let breakout_high_12 = breakout_high_n(ohlcv, 12);
    let breakout_low_12 = breakout_low_n(ohlcv, 12);
    let breakout_high_24 = breakout_high_n(ohlcv, 24);
    let breakout_low_24 = breakout_low_n(ohlcv, 24);

    let return_1_over_vol = safed(return_1 / vol_rolling_3);
    let return_6_over_vol = safed(return_6 / vol_rolling_12);

    let ema_fast_percent = safed((ema_fast - ema_slow) / ema_slow);
    let ema_slow_percent = safed((ema_slow - ema_long) / ema_long);

    let trend_strength = ema_fast_percent.abs();

    let trend_persistence_3 = trend_persistence_n(ohlcv, 3);
    let trend_persistence_6 = trend_persistence_n(ohlcv, 6);
    let trend_persistence_12 = trend_persistence_n(ohlcv, 12);

    let volatility_regime = safed(vol_rolling_3 / vol_rolling_12);

    let compression_ratio_6 = compression_ratio_n(ohlcv, 6, vol_rolling_6);
    let compression_ratio_12 = compression_ratio_n(ohlcv, 12, vol_rolling_12);

    let range_ratio_6 = {
        let candle = &ohlcv[ohlcv.len() - 6];
        safed((candle.high - candle.low) / candle.close / vol_rolling_6)
    };
    let range_ratio_12 = {
        let candle = &ohlcv[ohlcv.len() - 12];
        safed((candle.high - candle.low) / candle.close / vol_rolling_12)
    };

    let volume_acceleration = volume_change_1 - volume_change_3;

    let volume_volatility_3 = volume_volatility_n(ohlcv, 3);
    let volume_volatility_6 = volume_volatility_n(ohlcv, 6);
    let volume_volatility_12 = volume_volatility_n(ohlcv, 12);

    let return_autocorr_3 = return_autocorr_n(ohlcv, 3);
    let return_autocorr_6 = return_autocorr_n(ohlcv, 6);
    let return_autocorr_12 = return_autocorr_n(ohlcv, 12);

    let vol_autocorr_3 = vol_autocorr_n(ohlcv, 3);
    let vol_autocorr_6 = vol_autocorr_n(ohlcv, 6);
    let vol_autocorr_12 = vol_autocorr_n(ohlcv, 12);

    let momentum_decay = safed(return_1 / return_6);

    let trend_memory_3 = trend_memory_n(ohlcv, 3);
    let trend_memory_6 = trend_memory_n(ohlcv, 6);
    let trend_memory_12 = trend_memory_n(ohlcv, 12);

    let downside_vol_3 = downside_vol_n(ohlcv, 3);
    let upside_vol_3 = upside_vol_n(ohlcv, 3);
    let downside_vol_6 = downside_vol_n(ohlcv, 6);
    let upside_vol_6 = upside_vol_n(ohlcv, 6);

    let skewness_returns_3 = returns_skew_n(ohlcv, 3);
    let kurtosis_returns_3 = returns_kurtosis_n(ohlcv, 3);
    let skewness_returns_6 = returns_skew_n(ohlcv, 6);
    let kurtosis_returns_6 = returns_kurtosis_n(ohlcv, 6);

    let tail_risk_proxy_3 = tail_risk_proxy_n(ohlcv, 3, vol_rolling_3);
    let tail_risk_proxy_6 = tail_risk_proxy_n(ohlcv, 6, vol_rolling_6);
    let tail_risk_proxy_12 = tail_risk_proxy_n(ohlcv, 12, vol_rolling_12);

    let distance_to_vwap = {
        let candle = ohlcv.last().unwrap();
        let vwap = vwap(candle);
        safed((candle.close - vwap) / vwap)
    };

    BTreeMap::from([
        ("return_1".to_string(), return_1),
        ("return_3".to_string(), return_3),
        ("return_6".to_string(), return_6),
        ("return_12".to_string(), return_12),
        ("log_return_1".to_string(), log_return_1),
        ("log_return_3".to_string(), log_return_3),
        ("log_return_6".to_string(), log_return_6),
        ("log_return_12".to_string(), log_return_12),
        ("vol_rolling_3".to_string(), vol_rolling_3),
        ("vol_rolling_6".to_string(), vol_rolling_6),
        ("vol_rolling_12".to_string(), vol_rolling_12),
        ("volume_change_1".to_string(), volume_change_1),
        ("volume_change_3".to_string(), volume_change_3),
        ("volume_change_6".to_string(), volume_change_6),
        ("ema_fast".to_string(), ema_fast_percent),
        ("ema_slow".to_string(), ema_slow_percent),
        ("rsi_6".to_string(), rsi_6),
        ("rsi_12".to_string(), rsi_12),
        ("macd_diff".to_string(), macd_diff),
        ("bb_percent".to_string(), bb_percent),
        ("zscore".to_string(), zscore),
        ("mean_reversion".to_string(), mean_reversion),
        ("breakout_high_12".to_string(), breakout_high_12),
        ("breakout_low_12".to_string(), breakout_low_12),
        ("breakout_high_24".to_string(), breakout_high_24),
        ("breakout_low_24".to_string(), breakout_low_24),
        ("return_1_over_vol".to_string(), return_1_over_vol),
        ("return_6_over_vol".to_string(), return_6_over_vol),
        ("trend_strength".to_string(), trend_strength),
        ("trend_persistence_3".to_string(), trend_persistence_3),
        ("trend_persistence_6".to_string(), trend_persistence_6),
        ("trend_persistence_12".to_string(), trend_persistence_12),
        ("volatility_regime".to_string(), volatility_regime),
        ("compression_ratio_6".to_string(), compression_ratio_6),
        ("compression_ratio_12".to_string(), compression_ratio_12),
        ("range_ratio_6".to_string(), range_ratio_6),
        ("range_ratio_12".to_string(), range_ratio_12),
        ("volume_acceleration".to_string(), volume_acceleration),
        ("volume_volatility_3".to_string(), volume_volatility_3),
        ("volume_volatility_6".to_string(), volume_volatility_6),
        ("volume_volatility_12".to_string(), volume_volatility_12),
        ("return_autocorr_3".to_string(), return_autocorr_3),
        ("return_autocorr_6".to_string(), return_autocorr_6),
        ("return_autocorr_12".to_string(), return_autocorr_12),
        ("vol_autocorr_3".to_string(), vol_autocorr_3),
        ("vol_autocorr_6".to_string(), vol_autocorr_6),
        ("vol_autocorr_12".to_string(), vol_autocorr_12),
        ("momentum_decay".to_string(), momentum_decay),
        ("trend_memory_3".to_string(), trend_memory_3),
        ("trend_memory_6".to_string(), trend_memory_6),
        ("trend_memory_12".to_string(), trend_memory_12),
        ("downside_vol_3".to_string(), downside_vol_3),
        ("upside_vol_3".to_string(), upside_vol_3),
        ("downside_vol_6".to_string(), downside_vol_6),
        ("upside_vol_6".to_string(), upside_vol_6),
        ("skewness_returns_3".to_string(), skewness_returns_3),
        ("kurtosis_returns_3".to_string(), kurtosis_returns_3),
        ("skewness_returns_6".to_string(), skewness_returns_6),
        ("kurtosis_returns_6".to_string(), kurtosis_returns_6),
        ("tail_risk_proxy_3".to_string(), tail_risk_proxy_3),
        ("tail_risk_proxy_6".to_string(), tail_risk_proxy_6),
        ("tail_risk_proxy_12".to_string(), tail_risk_proxy_12),
        ("distance_to_vwap".to_string(), distance_to_vwap),
    ])
}

pub fn collect_targets(ohlcv: &[Candle], config: &AdditionalConfig) -> BTreeMap<String, f64> {
    let future_close = ohlcv[ohlcv.len() - 1].close;
    let future_high = ohlcv[ohlcv.len() - 1].high;
    let future_low = ohlcv[ohlcv.len() - 1].low;

    let future_volume_return = volume_return_k(ohlcv, 1);

    let ema_fast = ema(ohlcv, 6);
    let ema_slow = ema(ohlcv, 24);

    let future_volatility = vol_rolling_n(ohlcv, 3);
    let future_trend_strength = safed((ema_fast - ema_slow) / ema_slow).abs();
    let future_range = safed((future_high - future_low) / future_close);
    let future_return_mean = returns_mean_n(ohlcv, 3);
    let future_return_std = returns_std_n(ohlcv, 3);
    let future_return_skew = returns_skew_n(ohlcv, 3);
    let future_return_kurtosis = returns_kurtosis_n(ohlcv, 3);

    let tail_risk_proxy = tail_risk_proxy_n(ohlcv, 6, future_volatility);
    let risk_score = future_volatility * tail_risk_proxy;
    let drawdown_probability = drawdown_probability_n(ohlcv, 6, config.drawdown_threshold);
    let tail_event_probability = tail_event_probability_n(ohlcv, 6, config.tail_event_k);
    let volatility_spike_probability =
        volatility_spike_probability_n(ohlcv, 6, config.volatility_spike_k);
    let liquidity_drop_probability =
        liquidity_drop_probability_n(ohlcv, 6, config.liquidity_drop_k);

    let future_return = return_k(ohlcv, 1);
    let action_type = calculate_action_type(
        future_return,
        risk_score,
        config.action_risk_threshold,
        config.action_move_threshold,
    );
    let position_size = calculate_position_size(future_return, risk_score, config.base_position_size);

    BTreeMap::from([
        ("future_volatility".to_string(), future_volatility),
        ("future_volume_return".to_string(), future_volume_return),
        ("future_trend_strength".to_string(), future_trend_strength),
        ("future_range".to_string(), future_range),
        ("future_return_mean".to_string(), future_return_mean),
        ("future_return_std".to_string(), future_return_std),
        ("future_return_skewness".to_string(), future_return_skew),
        ("future_return_kurtosis".to_string(), future_return_kurtosis),
        ("risk_score".to_string(), risk_score),
        ("drawdown_probability".to_string(), drawdown_probability),
        ("tail_event_probability".to_string(), tail_event_probability),
        (
            "volatility_spike_probability".to_string(),
            volatility_spike_probability,
        ),
        (
            "liquidity_drop_probability".to_string(),
            liquidity_drop_probability,
        ),
        ("future_return".to_string(), future_return),
        ("action_type".to_string(), action_type),
        ("position_size".to_string(), position_size),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candles(len: usize) -> Vec<Candle> {
        (0..len)
            .map(|i| Candle {
                open: 100.0 + i as f64,
                high: 101.0 + i as f64,
                low: 99.0 + i as f64,
                close: 100.5 + i as f64,
                volume: 10.0 + i as f64,
            })
            .collect()
    }

    #[test]
    fn feature_fields_match_collect_features_output() {
        let features = collect_features(&candles(48));
        let produced = features.keys().cloned().collect::<Vec<_>>();
        let mut expected = FEATURE_FIELDS.iter().map(|field| field.to_string()).collect::<Vec<_>>();
        expected.sort();

        assert_eq!(produced, expected);
    }

    #[test]
    fn target_fields_match_collect_targets_output() {
        let targets = collect_targets(&candles(48), &AdditionalConfig::default());
        let produced = targets.keys().cloned().collect::<Vec<_>>();
        let mut expected = TARGET_FIELDS.iter().map(|field| field.to_string()).collect::<Vec<_>>();
        expected.sort();

        assert_eq!(produced, expected);
    }
}