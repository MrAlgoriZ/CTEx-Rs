pub mod ensemble;
pub mod layers;
pub mod metrics;
pub mod model;

pub mod decisiontree;
pub mod extratrees;
pub mod knn;
pub mod linear;
pub mod randomforest;
pub mod ridge;
pub mod tests;
pub mod xgboost;

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone)]
#[serde(rename_all = "snake_case")]
pub enum ModelStructure {
    Ensemble,
    Single,
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    Regression,
    Classification,
}

/// Declares which fields a layer receives as input.
///
/// The selectors never mention concrete field names:
/// - `base` includes every base dataset feature;
/// - `previous` includes the outputs of the immediately preceding layer;
/// - `all_previous` includes outputs of every earlier layer;
/// - `explicit` allows additively selecting any extra field by name.
///
/// This makes new base fields and new model outputs flow through the layers
/// automatically.
#[derive(Debug, serde::Deserialize, serde::Serialize, Clone)]
#[serde(default)]
pub struct LayerFeatures {
    pub base: bool,
    pub previous: bool,
    pub all_previous: bool,
    pub explicit: Vec<String>,
}

impl Default for LayerFeatures {
    fn default() -> Self {
        Self {
            base: true,
            previous: true,
            all_previous: false,
            explicit: Vec::new(),
        }
    }
}

impl LayerFeatures {
    pub fn resolve(
        &self,
        base: &[String],
        previous: &[String],
        all_previous: &[String],
    ) -> Vec<String> {
        let mut resolved = Vec::new();

        if self.base {
            extend_unique(&mut resolved, base.iter().cloned());
        }
        if self.previous {
            extend_unique(&mut resolved, previous.iter().cloned());
        }
        if self.all_previous {
            extend_unique(&mut resolved, all_previous.iter().cloned());
        }
        extend_unique(&mut resolved, self.explicit.iter().cloned());

        resolved
    }
}

fn extend_unique<I>(target: &mut Vec<String>, values: I)
where
    I: IntoIterator<Item = String>,
{
    for value in values {
        if !target.contains(&value) {
            target.push(value);
        }
    }
}

/// A dynamic layer definition. The number of layers, the number of models in
/// each layer and their targets are all driven by configuration.
#[derive(Debug, serde::Deserialize, serde::Serialize, Clone)]
pub struct LayerParams {
    pub name: String,
    #[serde(default)]
    pub features: LayerFeatures,
    pub models: Vec<SingleModelParams>,
}

impl LayerParams {
    pub fn targets(&self) -> Vec<String> {
        self.models
            .iter()
            .map(|model| model.target_name().to_string())
            .collect()
    }
}

#[derive(Debug, serde::Deserialize, serde::Serialize, Clone)]
#[serde(tag = "kind")]
pub enum SingleModelParams {
    XGBoost {
        task_type: TaskType,
        target_type: String,
        n_estimators: usize,
        max_depth: u16,
    },
    RandomForest {
        task_type: TaskType,
        target_type: String,
        n_trees: usize,
        max_depth: u16,
        min_samples_leaf: usize,
        min_samples_split: usize,
        m: usize,
    },
    ExtraTrees {
        task_type: TaskType,
        target_type: String,
        n_trees: usize,
        max_depth: u16,
        min_samples_leaf: usize,
        min_samples_split: usize,
        m: usize,
    },
    Linear {
        task_type: TaskType,
        target_type: String,
        solver: String,
    },
    Ridge {
        task_type: TaskType,
        target_type: String,
        alpha: f64,
        solver: String,
    },
    DecisionTree {
        task_type: TaskType,
        target_type: String,
        max_depth: u16,
        min_samples_leaf: usize,
        min_samples_split: usize,
    },
    KNN {
        task_type: TaskType,
        target_type: String,
        algorithm: String,
        weight: String,
        k: usize,
    },
}

impl SingleModelParams {
    /// The field this model predicts. Any name is accepted, which means new
    /// target fields do not require changes to the model system.
    pub fn target_name(&self) -> &str {
        match self {
            SingleModelParams::XGBoost { target_type, .. }
            | SingleModelParams::RandomForest { target_type, .. }
            | SingleModelParams::ExtraTrees { target_type, .. }
            | SingleModelParams::Linear { target_type, .. }
            | SingleModelParams::Ridge { target_type, .. }
            | SingleModelParams::DecisionTree { target_type, .. }
            | SingleModelParams::KNN { target_type, .. } => target_type,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            SingleModelParams::XGBoost { .. } => "XGBoost",
            SingleModelParams::RandomForest { .. } => "RandomForest",
            SingleModelParams::ExtraTrees { .. } => "ExtraTrees",
            SingleModelParams::Linear { .. } => "Linear",
            SingleModelParams::Ridge { .. } => "Ridge",
            SingleModelParams::DecisionTree { .. } => "DecisionTree",
            SingleModelParams::KNN { .. } => "KNN",
        }
    }
}

#[derive(Debug, serde::Deserialize, serde::Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelParams {
    Ensemble { layers: Vec<LayerParams> },
    Single { params: SingleModelParams },
}

impl ModelParams {
    /// All targets produced by the configured model structure.
    pub fn targets(&self) -> Vec<String> {
        match self {
            ModelParams::Ensemble { layers } => layers
                .iter()
                .flat_map(|layer| layer.targets())
                .collect::<Vec<_>>(),
            ModelParams::Single { params } => vec![params.target_name().to_string()],
        }
    }

    /// The primary prediction target implied by the configuration: the first
    /// target of the final ensemble layer, or the single model's target.
    ///
    /// Used as the default whenever `runtime.prediction_target` is omitted,
    /// so `model.yaml` stays the single source of truth for targets.
    pub fn default_prediction_target(&self) -> Option<String> {
        match self {
            ModelParams::Ensemble { layers } => layers
                .last()
                .and_then(|layer| layer.models.first())
                .map(|model| model.target_name().to_string()),
            ModelParams::Single { params } => Some(params.target_name().to_string()),
        }
    }

    /// Targets whose predictions are persisted as derived `<target>_pred` /
    /// `<target>_confidence` fields.
    ///
    /// These are every ensemble target except the final layer's targets. A
    /// single model does not persist intermediate predictions.
    pub fn intermediate_targets(&self) -> Vec<String> {
        match self {
            ModelParams::Ensemble { layers } => {
                if layers.len() <= 1 {
                    return Vec::new();
                }

                layers[..layers.len() - 1]
                    .iter()
                    .flat_map(|layer| layer.targets())
                    .collect()
            }
            ModelParams::Single { .. } => Vec::new(),
        }
    }
}
