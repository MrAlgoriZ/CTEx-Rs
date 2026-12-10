use crate::data::process::data_collection::{OHLCV_LEN, collect_features};
use crate::data::requests::database::standart::{
    SQLStandart, get_confidence_name, get_prediction_name, is_derived_field,
};
use crate::data::requests::time::TimeRequest;

use std::collections::{BTreeMap, HashMap};
use std::ops::Add;

#[derive(Clone, Copy)]
pub struct Candle {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Clone, Copy)]
pub struct CandleWithTimestamp {
    pub timestamp: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl CandleWithTimestamp {
    pub fn to_candle(self) -> Candle {
        Candle {
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(unused)]
pub struct Ticker {
    pub bid: f64,
    pub ask: f64,
}

#[derive(Debug, Clone)]
pub struct CircleTime {
    pub hour_sin: f64,
    pub hour_cos: f64,
    pub min_sin: f64,
    pub min_cos: f64,
}

impl CircleTime {
    pub fn to_tuple(&self) -> (f64, f64, f64, f64) {
        (self.hour_sin, self.hour_cos, self.min_sin, self.min_cos)
    }
}

#[derive(Debug, Clone)]
pub struct DataMap {
    pub symbol: Option<String>,
    data: BTreeMap<String, f64>,
}

impl DataMap {
    pub fn new(symbol: Option<String>, data: BTreeMap<String, f64>) -> Self {
        Self { symbol, data }
    }

    /// Returns `true` when the map contains `key`.
    pub fn contains(&self, key: &str) -> bool {
        self.data.contains_key(key)
    }

    /// Returns `true` when at least one of `keys` exists in the map.
    #[allow(dead_code)]
    pub fn contains_any(&self, keys: &[String]) -> bool {
        keys.iter().any(|key| self.data.contains_key(key))
    }

    /// Selects the given fields, preserving their order.
    pub fn select(&self, columns: &[String]) -> DataMap {
        let mut map = BTreeMap::new();

        for column in columns {
            if let Some(value) = self.data.get(column) {
                map.insert(column.clone(), *value);
            }
        }

        DataMap {
            symbol: self.symbol.clone(),
            data: map,
        }
    }

    /// Brings the map into the common standard described by `standart`.
    ///
    /// No field name, position or count is assumed: the standard itself is
    /// fully dynamic.
    pub fn to_standart(&self, standart: &SQLStandart) -> DataMap {
        self.select(&standart.columns())
    }

    /// Keeps only target fields explicitly requested by the caller.
    pub fn only_targets(&self, targets: &[String]) -> DataMap {
        self.select(targets)
    }

    /// Keeps only prediction and confidence fields produced by model layers.
    pub fn prediction_features(&self) -> DataMap {
        let data = self
            .data
            .iter()
            .filter(|(key, _)| is_derived_field(key))
            .map(|(key, value)| (key.clone(), *value))
            .collect();

        DataMap {
            symbol: self.symbol.clone(),
            data,
        }
    }

    pub fn init(symbol: Option<&str>, ohlcv: Vec<Candle>, timeframe: &str) -> Self {
        let ohlcv_wrapped = ohlcv[..OHLCV_LEN].try_into().unwrap();
        let timeframe = Timeframe::from_str(timeframe).unwrap().seconds().unwrap();
        let (hour_sin, hour_cos, minute_sin, minute_cos) = TimeRequest::new().get_time().to_tuple();

        let mut features = collect_features(ohlcv_wrapped);

        features.insert("timeframe".to_string(), timeframe);
        features.insert("hour_sin".to_string(), hour_sin);
        features.insert("hour_cos".to_string(), hour_cos);
        features.insert("minute_sin".to_string(), minute_sin);
        features.insert("minute_cos".to_string(), minute_cos);

        DataMap {
            symbol: symbol.map(|s| s.to_string()),
            data: features,
        }
    }

    pub fn with_time(mut self, time: CircleTime) -> Self {
        let (hour_sin, hour_cos, minute_sin, minute_cos) = time.to_tuple();

        self.insert("hour_sin".to_string(), hour_sin);
        self.insert("hour_cos".to_string(), hour_cos);
        self.insert("minute_sin".to_string(), minute_sin);
        self.insert("minute_cos".to_string(), minute_cos);

        self
    }

    pub fn from_slice(
        symbol: Option<&str>,
        timeframe: &str,
        candles: &[CandleWithTimestamp],
    ) -> Self {
        let ohlcv: Vec<Candle> = candles.iter().map(|candle| candle.to_candle()).collect();
        let time =
            TimeRequest::from_timestamp(candles[(candles.len() - 1) - 1].timestamp).get_time();

        Self::init(symbol, ohlcv, timeframe).with_time(time)
    }

    pub fn generate_accuracy(targets: &[String]) -> Self {
        Self {
            symbol: None,
            data: targets
                .iter()
                .map(|target| (get_confidence_name(target), 100.0))
                .collect(),
        }
    }

    pub fn generate_predictions(targets: &DataMap) -> Self {
        Self {
            symbol: None,
            data: targets
                .get_data()
                .iter()
                .filter(|(key, _)| !is_derived_field(key))
                .map(|(key, value)| (get_prediction_name(key), *value))
                .collect(),
        }
    }

    pub fn to_hashmap(&self) -> HashMap<String, f64> {
        let mut map = HashMap::new();
        for (key, value) in self.data.iter() {
            map.insert(key.clone(), *value);
        }
        map
    }
}

impl DataMap {
    pub fn get(&self, key: &str) -> Option<&f64> {
        self.data.get(key)
    }

    pub fn insert(&mut self, key: String, value: f64) {
        self.data.insert(key, value);
    }

    #[allow(dead_code)]
    pub fn entry(&mut self, key: String) -> std::collections::btree_map::Entry<'_, String, f64> {
        self.data.entry(key)
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn get_keys(&self) -> Vec<String> {
        self.data.keys().cloned().collect::<Vec<_>>()
    }

    pub fn get_data(&self) -> &BTreeMap<String, f64> {
        &self.data
    }
}

impl Add<DataMap> for DataMap {
    type Output = DataMap;

    fn add(mut self, rhs: DataMap) -> Self::Output {
        self.data.extend(rhs.data);
        self.symbol = self.symbol.or(rhs.symbol);

        self
    }
}

impl Add<BTreeMap<String, f64>> for DataMap {
    type Output = DataMap;

    fn add(mut self, rhs: BTreeMap<String, f64>) -> Self::Output {
        self.data.extend(rhs);
        self
    }
}

pub enum Timeframe {
    M1,
    M3,
    M5,
    M15,
    M30,
    H1,
    H2,
    H4,
    H6,
    H8,
    H12,
    D1,
    D3,
    W1,
}

impl Timeframe {
    pub fn seconds(self) -> Option<f64> {
        match self {
            Timeframe::M1 => Some(60.0),
            Timeframe::M3 => Some(180.0),
            Timeframe::M5 => Some(300.0),
            Timeframe::M15 => Some(900.0),
            Timeframe::M30 => Some(1800.0),

            Timeframe::H1 => Some(3600.0),
            Timeframe::H2 => Some(7200.0),
            Timeframe::H4 => Some(14400.0),
            Timeframe::H6 => Some(21600.0),
            Timeframe::H8 => Some(28800.0),
            Timeframe::H12 => Some(43200.0),

            Timeframe::D1 => Some(86400.0),
            Timeframe::D3 => Some(259200.0),
            Timeframe::W1 => Some(604800.0),
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "1m" => Some(Timeframe::M1),
            "3m" => Some(Timeframe::M3),
            "5m" => Some(Timeframe::M5),
            "15m" => Some(Timeframe::M15),
            "30m" => Some(Timeframe::M30),

            "1h" => Some(Timeframe::H1),
            "2h" => Some(Timeframe::H2),
            "4h" => Some(Timeframe::H4),
            "6h" => Some(Timeframe::H6),
            "8h" => Some(Timeframe::H8),
            "12h" => Some(Timeframe::H12),

            "1d" => Some(Timeframe::D1),
            "3d" => Some(Timeframe::D3),
            "1w" => Some(Timeframe::W1),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::requests::database::standart::SQLStandart;
    use std::collections::BTreeMap;

    fn map() -> DataMap {
        DataMap::new(
            Some("ANY".to_string()),
            BTreeMap::from([
                ("feature_a".to_string(), 1.0),
                ("feature_b".to_string(), 2.0),
                ("custom_target".to_string(), 3.0),
                ("custom_target_pred".to_string(), 3.5),
                ("custom_target_confidence".to_string(), 90.0),
            ]),
        )
    }

    #[test]
    fn to_standart_selects_any_dynamic_field_set() {
        let standard = SQLStandart::new(["feature_b"], ["custom_target"]);
        let selected = map().to_standart(&standard);

        assert_eq!(selected.len(), 2);
        assert_eq!(selected.get("feature_b"), Some(&2.0));
        assert_eq!(selected.get("custom_target"), Some(&3.0));
        assert!(selected.get("feature_a").is_none());
    }

    #[test]
    fn prediction_features_follow_the_naming_convention() {
        let predictions = map().prediction_features();

        assert_eq!(predictions.len(), 2);
        assert_eq!(predictions.get("custom_target_pred"), Some(&3.5));
        assert_eq!(predictions.get("custom_target_confidence"), Some(&90.0));
        assert!(predictions.get("custom_target").is_none());
    }

    #[test]
    fn accuracy_and_predictions_do_not_depend_on_known_fields() {
        let targets = DataMap::new(
            None,
            BTreeMap::from([
                ("alpha".to_string(), 1.0),
                ("beta".to_string(), 2.0),
                ("alpha_pred".to_string(), 3.0),
            ]),
        );

        let predictions = DataMap::generate_predictions(&targets);
        assert_eq!(predictions.get("alpha_pred"), Some(&1.0));
        assert_eq!(predictions.get("beta_pred"), Some(&2.0));
        // Derived fields are not re-wrapped into another prediction field.
        assert!(predictions.get("alpha_pred_pred").is_none());

        let accuracy = DataMap::generate_accuracy(&["alpha".to_string(), "beta".to_string()]);
        assert_eq!(accuracy.get("alpha_confidence"), Some(&100.0));
        assert_eq!(accuracy.get("beta_confidence"), Some(&100.0));
    }
}
