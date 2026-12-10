pub mod auxiliary;
pub mod basic;

/// A raw market candle consumed by the feature pipeline.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Candle {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}