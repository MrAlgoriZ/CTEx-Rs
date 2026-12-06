pub mod background;
pub mod loader;
pub mod loaderwm;
pub mod manager;
pub mod training;
pub mod traits;

pub enum CyclePhase {
    Warmup,
    Active,
}
