use serde::{Deserialize, Serialize};

use crate::models::{ModelParams, ModelStructure, TaskType};

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Config {
    pub model: ModelConfig,
    pub backend: BackendConfig,
    pub prints: PrintsConfig,
    pub behaviour: BehaviourConfig,
    pub runtime: RuntimeConfig,
    pub exchange: ExchangeConfig,
    pub plugins: PluginsConfig,
}

/// Core-side configuration of the dynamic plugin system (`config/plugins.yaml`).
///
/// The core never inspects plugin-specific YAML files or hard-codes plugin
/// names/counts here: entries only control enablement and per-plugin field
/// selection by the name reported by each plugin's own manifest.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct PluginsConfig {
    /// Directory scanned for compiled plugin libraries.
    pub plugins_dir: String,
    /// Minimum number of non-null rows required per mandatory column before
    /// training is allowed to start.
    pub min_train_rows: usize,
    /// Per-plugin overrides keyed by the plugin manifest name.
    pub plugins: std::collections::HashMap<String, PluginEntryConfig>,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            plugins_dir: "plugins".to_string(),
            min_train_rows: 500,
            plugins: std::collections::HashMap::new(),
        }
    }
}

/// Enablement and field selection for a single discovered plugin.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct PluginEntryConfig {
    /// Disabled plugins are skipped entirely (including their dependencies).
    pub enabled: bool,
    /// Fields consumed from this plugin. Empty means "all provided fields".
    pub fields: Vec<String>,
}

impl Default for PluginEntryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            fields: Vec::new(),
        }
    }
}

impl PluginsConfig {
    /// Whether a discovered plugin should be active. Plugins not mentioned in
    /// the configuration are enabled by default.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.plugins
            .get(name)
            .map(|entry| entry.enabled)
            .unwrap_or(true)
    }

    /// Selected fields for a plugin; empty means everything it provides.
    pub fn selected_fields(&self, name: &str) -> Vec<String> {
        self.plugins
            .get(name)
            .map(|entry| entry.fields.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ModelConfig {
    pub model_struct: ModelStructure,
    pub params: ModelParams,
    pub train_test_split: TrainTestSplit,
    pub metric: MetricType,
    pub generate_plots: bool,
    pub seed: u64,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct TrainTestSplit {
    pub train_ratio: f32,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(rename_all = "UPPERCASE")]
pub enum MetricType {
    MAE,
    MSE,
    RMSE,
    R2,
    Acc,
    Percent,
    RAll,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct BehaviourConfig {
    pub success_percent: f64,
    pub accuracy_capacity: usize,
    pub predictions_capacity: usize,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PrintsConfig {
    pub model: ModelPrintsConfig,
    pub cycle: CyclePrintsConfig,
    pub manager: ManagerPrintsConfig,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ModelPrintsConfig {
    pub skipped_values: bool,
    pub metrics: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct BackendConfig {
    pub enabled: bool,
    pub listener: String,
    pub admin_password: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ManagerPrintsConfig {
    pub manager_init: bool,
    pub additional_manager_prints: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CyclePrintsConfig {
    pub volatility: bool,
    pub cycle_start: bool,
    pub price: bool,
    pub target: bool,
    pub prediction: bool,
    pub accuracy: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeType {
    Realtime,
    Backtest,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RuntimeConfig {
    #[serde(rename = "type")]
    pub runtime_type: RuntimeType,
    pub with_training: bool,
    pub with_saves: bool,
    pub with_model: bool,
    pub cycle_type: CycleType,
    pub mode: PrintMode,
    /// Field that prediction loops read from the model output. Optional: when
    /// omitted, the last target configured in `model.yaml` is used instead
    /// (see [`Config::resolved_prediction_target`]).
    #[serde(default)]
    pub prediction_target: Option<String>,
}

impl Config {
    /// The explicitly configured `runtime.prediction_target`, if any.
    ///
    /// Blank values count as unset. Unlike [`Config::resolved_prediction_target`],
    /// this never falls back to model-derived targets — use it wherever an
    /// absent setting must mean "no requirement at all" (data loading).
    pub fn explicit_prediction_target(&self) -> Option<&str> {
        self.runtime
            .prediction_target
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty())
    }

    /// Resolves the prediction target used across cycles and training checks.
    ///
    /// Order of precedence:
    /// 1. the explicit `runtime.prediction_target` setting;
    /// 2. the primary target implied by `model.yaml` (the final ensemble
    ///    layer's first target, or the single model's target);
    /// 3. `None` — data loading runs without any target requirement.
    pub fn resolved_prediction_target(&self) -> Option<String> {
        self.explicit_prediction_target()
            .map(str::to_string)
            .or_else(|| self.model.params.default_prediction_target())
            .filter(|target| !target.is_empty())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ExchangeConfig {
    pub symbols: Vec<String>,
    pub servers: Vec<String>,
    pub main_exchange: String,
    pub timeframes: TimeframesConfig,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct TimeframesConfig {
    #[serde(rename = "main")]
    pub main_timeframe: String,
    #[serde(rename = "background")]
    pub background_timeframe: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CycleType {
    Loader,
    Loaderwm,
    Training,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum PrintMode {
    Log,
    Print,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: ModelConfig {
                model_struct: ModelStructure::Single,
                params: ModelParams::Single {
                    params: crate::models::SingleModelParams::XGBoost {
                        task_type: TaskType::Regression,
                        target_type: "future_return".to_string(),
                        n_estimators: 100,
                        max_depth: 5,
                    },
                },
                train_test_split: TrainTestSplit { train_ratio: 0.8 },
                metric: MetricType::R2,
                generate_plots: false,
                seed: 42,
            },
            backend: BackendConfig {
                enabled: true,
                listener: "0.0.0.0:3000".to_string(),
                admin_password: "123".to_string(),
            },
            prints: PrintsConfig {
                model: ModelPrintsConfig {
                    skipped_values: true,
                    metrics: false,
                },
                cycle: CyclePrintsConfig {
                    volatility: true,
                    cycle_start: true,

                    price: false,
                    target: true,
                    prediction: true,
                    accuracy: true,
                },
                manager: ManagerPrintsConfig {
                    manager_init: true,
                    additional_manager_prints: true,
                },
            },
            behaviour: BehaviourConfig {
                success_percent: 0.125,
                accuracy_capacity: 192,
                predictions_capacity: 96,
            },
            runtime: RuntimeConfig {
                runtime_type: RuntimeType::Realtime,
                with_training: false,
                with_model: false,
                with_saves: true,
                cycle_type: CycleType::Loader,
                mode: PrintMode::Print,
                prediction_target: None,
            },
            exchange: ExchangeConfig {
                symbols: vec!["BTCUSDT".to_string()],
                servers: vec!["127.0.0.1:3737".to_string()],
                main_exchange: "binance".to_string(),
                timeframes: TimeframesConfig {
                    main_timeframe: "15m".to_string(),
                    background_timeframe: "1m".to_string(),
                },
            },
            plugins: PluginsConfig::default(),
        }
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        ModelConfig {
            model_struct: ModelStructure::Single,
            params: ModelParams::Single {
                params: crate::models::SingleModelParams::XGBoost {
                    task_type: TaskType::Regression,
                    target_type: "future_return".to_string(),
                    n_estimators: 100,
                    max_depth: 5,
                },
            },
            train_test_split: TrainTestSplit { train_ratio: 0.8 },
            metric: MetricType::R2,
            generate_plots: false,
            seed: 42,
        }
    }
}

impl Default for BackendConfig {
    fn default() -> Self {
        BackendConfig {
            enabled: true,
            listener: "0.0.0.0:3000".to_string(),
            admin_password: "123".to_string(),
        }
    }
}

impl Default for PrintsConfig {
    fn default() -> Self {
        PrintsConfig {
            model: ModelPrintsConfig {
                skipped_values: true,
                metrics: false,
            },
            cycle: CyclePrintsConfig {
                volatility: true,
                cycle_start: true,

                price: false,
                target: true,
                prediction: true,
                accuracy: true,
            },
            manager: ManagerPrintsConfig {
                manager_init: true,
                additional_manager_prints: true,
            },
        }
    }
}

impl Default for BehaviourConfig {
    fn default() -> Self {
        BehaviourConfig {
            success_percent: 0.125,
            accuracy_capacity: 192,
            predictions_capacity: 96,
        }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        RuntimeConfig {
            runtime_type: RuntimeType::Realtime,
            with_training: false,
            with_model: false,
            with_saves: true,
            cycle_type: CycleType::Loader,
            mode: PrintMode::Print,
            prediction_target: None,
        }
    }
}

impl Default for ExchangeConfig {
    fn default() -> Self {
        ExchangeConfig {
            symbols: vec!["BTCUSDT".to_string()],
            servers: vec!["127.0.0.1:3737".to_string()],
            main_exchange: "binance".to_string(),
            timeframes: TimeframesConfig {
                main_timeframe: "15m".to_string(),
                background_timeframe: "1m".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_model_config_deserializes_dynamic_layers() {
        let yaml = include_str!("../../../../config/model.yaml");
        let config: ModelConfig =
            serde_yaml::from_str(yaml).expect("config/model.yaml should deserialize");

        match &config.params {
            ModelParams::Ensemble { layers } => {
                assert!(!layers.is_empty());
                assert!(layers.iter().all(|layer| !layer.models.is_empty()));
                assert!(!config.params.targets().is_empty());

                let final_targets = layers.last().unwrap().targets();
                let intermediate = config.params.intermediate_targets();
                assert!(
                    intermediate
                        .iter()
                        .all(|target| !final_targets.contains(target))
                );
                assert_eq!(
                    intermediate.len() + final_targets.len(),
                    config.params.targets().len()
                );
            }
            ModelParams::Single { .. } => panic!("expected an ensemble configuration"),
        }
    }

    #[test]
    fn shipped_runtime_config_deserializes() {
        let yaml = include_str!("../../../../config/runtime.yaml");
        let config: RuntimeConfig =
            serde_yaml::from_str(yaml).expect("config/runtime.yaml should deserialize");
        // The setting is optional: both an explicit value and its absence are
        // valid configurations.
        if let Some(target) = &config.prediction_target {
            assert!(!target.is_empty());
        }
    }

    #[test]
    fn runtime_prediction_target_is_optional() {
        let yaml = "\
type: backtest\n\
with_training: true\n\
with_saves: false\n\
with_model: true\n\
cycle_type: loader\n\
mode: print\n";

        let config: RuntimeConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.prediction_target, None);
    }

    #[test]
    fn runtime_prediction_target_is_configurable() {
        let yaml = "\
type: backtest\n\
with_training: true\n\
with_saves: false\n\
with_model: true\n\
cycle_type: training\n\
mode: print\n\
prediction_target: any_configured_target\n";

        let config: RuntimeConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.prediction_target, Some("any_configured_target".to_string()));
    }

    #[test]
    fn resolved_prediction_target_prefers_explicit_then_model_targets() {
        let mut config = Config::default();

        // No explicit setting and a configured model: the final layer's
        // primary (first) target wins — model.yaml stays the source of truth.
        config.model.params = ModelParams::Ensemble {
            layers: vec![crate::models::LayerParams {
                name: "layer".to_string(),
                features: Default::default(),
                models: vec![
                    crate::models::SingleModelParams::Linear {
                        task_type: TaskType::Regression,
                        target_type: "alpha".to_string(),
                        solver: "SVD".to_string(),
                    },
                    crate::models::SingleModelParams::Linear {
                        task_type: TaskType::Regression,
                        target_type: "omega".to_string(),
                        solver: "SVD".to_string(),
                    },
                ],
            }],
        };
        assert_eq!(config.resolved_prediction_target(), Some("alpha".to_string()));

        // An explicit setting always overrides the model-derived fallback.
        config.runtime.prediction_target = Some("explicit".to_string());
        assert_eq!(config.resolved_prediction_target(), Some("explicit".to_string()));
        assert_eq!(config.explicit_prediction_target(), Some("explicit"));

        // Blank values count as unset.
        config.runtime.prediction_target = Some("   ".to_string());
        assert_eq!(config.resolved_prediction_target(), Some("alpha".to_string()));

        // Without any usable configuration there is simply no target.
        config.runtime.prediction_target = None;
        config.model.params = ModelParams::Single {
            params: crate::models::SingleModelParams::Linear {
                task_type: TaskType::Regression,
                target_type: String::new(),
                solver: "SVD".to_string(),
            },
        };
        assert_eq!(config.resolved_prediction_target(), None);

        // Data loading semantics: an absent explicit setting means "no
        // requirement at all", never a model-derived one.
        config.runtime.prediction_target = None;
        assert_eq!(config.explicit_prediction_target(), None);
        config.runtime.prediction_target = Some("  ".to_string());
        assert_eq!(config.explicit_prediction_target(), None);
    }

    #[test]
    fn shipped_model_config_implies_future_return_as_default_target() {
        let yaml = include_str!("../../../../config/model.yaml");
        let config: ModelConfig = serde_yaml::from_str(yaml).expect("model.yaml deserializes");

        // The bundled ensemble's final layer leads with future_return, so
        // omitting runtime.prediction_target preserves the historical default.
        assert_eq!(
            config.params.default_prediction_target(),
            Some("future_return".to_string())
        );
    }

    #[test]
    fn arbitrary_layers_models_and_targets_can_be_configured() {
        let yaml = r#"
model_struct: ensemble
params:
  type: ensemble
  layers:
    - name: custom_layer
      features:
        base: true
        previous: false
        all_previous: false
        explicit:
          - an_extra_field
      models:
        - kind: Linear
          task_type: regression
          target_type: any_custom_target
          solver: SVD
train_test_split:
  train_ratio: 0.8
metric: R2
generate_plots: false
seed: 1
"#;

        let config: ModelConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.params.targets(), ["any_custom_target"]);

        match config.params {
            ModelParams::Ensemble { layers } => {
                assert_eq!(layers[0].name, "custom_layer");
                assert_eq!(layers[0].features.explicit, ["an_extra_field"]);
            }
            ModelParams::Single { .. } => panic!("expected an ensemble configuration"),
        }
    }
}
