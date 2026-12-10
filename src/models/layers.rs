use crate::data::requests::database::standart::SQLStandart;
use crate::models::LayerParams;

/// The resolved (concrete) standard for one configured layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerStandard {
    pub name: String,
    pub standart: SQLStandart,
}

/// Resolves the dynamic field selectors of every configured layer.
///
/// The resolution is purely data-driven:
/// * base features are whatever the caller discovered (typically the `dataset`
///   table columns, excluding targets and derived fields);
/// * previous outputs are derived from the previous layer's targets using the
///   prediction/confidence naming convention.
pub fn resolve_layer_standards(
    layers: &[LayerParams],
    base_columns: &[String],
) -> Vec<LayerStandard> {
    let mut resolved = Vec::with_capacity(layers.len());
    let mut previous_outputs: Vec<String> = Vec::new();
    let mut all_previous_outputs: Vec<String> = Vec::new();

    for layer in layers {
        let targets = layer.targets();
        let features =
            layer
                .features
                .resolve(base_columns, &previous_outputs, &all_previous_outputs);
        let standart = SQLStandart::new(features, targets);

        let outputs = standart.output_fields();
        previous_outputs = outputs.clone();
        all_previous_outputs.extend(outputs);

        resolved.push(LayerStandard {
            name: layer.name.clone(),
            standart,
        });
    }

    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LayerFeatures, SingleModelParams, TaskType};

    fn model(target: &str) -> SingleModelParams {
        SingleModelParams::Linear {
            task_type: TaskType::Regression,
            target_type: target.to_string(),
            solver: "SVD".to_string(),
        }
    }

    #[test]
    fn layers_follow_dynamically_discovered_fields() {
        let base = vec!["f1".to_string(), "f2".to_string()];
        let layers = vec![
            LayerParams {
                name: "first".to_string(),
                features: LayerFeatures {
                    base: true,
                    previous: false,
                    all_previous: false,
                    explicit: Vec::new(),
                },
                models: vec![model("alpha")],
            },
            LayerParams {
                name: "second".to_string(),
                features: LayerFeatures {
                    base: true,
                    previous: true,
                    all_previous: false,
                    explicit: Vec::new(),
                },
                models: vec![model("beta")],
            },
        ];

        let standards = resolve_layer_standards(&layers, &base);

        assert_eq!(standards[0].standart.features(), ["f1", "f2"]);
        assert_eq!(standards[0].standart.targets(), ["alpha"]);
        assert_eq!(
            standards[1].standart.features(),
            ["f1", "f2", "alpha_pred", "alpha_confidence"]
        );
        assert_eq!(standards[1].standart.targets(), ["beta"]);
    }

    #[test]
    fn adding_a_base_field_flows_into_all_base_layers_without_code_changes() {
        let mut base = vec!["f1".to_string()];
        let layers = vec![LayerParams {
            name: "first".to_string(),
            features: LayerFeatures::default(),
            models: vec![model("alpha")],
        }];

        let before = resolve_layer_standards(&layers, &base);
        base.push("brand_new_field".to_string());
        let after = resolve_layer_standards(&layers, &base);

        assert_eq!(before[0].standart.features().len(), 1);
        assert_eq!(after[0].standart.features(), ["f1", "brand_new_field"]);
    }

    #[test]
    fn third_layer_can_depend_only_on_previous_outputs() {
        let base = vec!["f1".to_string()];
        let layers = vec![
            LayerParams {
                name: "first".to_string(),
                features: LayerFeatures {
                    base: true,
                    previous: false,
                    all_previous: false,
                    explicit: Vec::new(),
                },
                models: vec![model("alpha")],
            },
            LayerParams {
                name: "second".to_string(),
                features: LayerFeatures {
                    base: false,
                    previous: true,
                    all_previous: false,
                    explicit: Vec::new(),
                },
                models: vec![model("beta")],
            },
        ];

        let standards = resolve_layer_standards(&layers, &base);

        assert_eq!(
            standards[1].standart.features(),
            ["alpha_pred", "alpha_confidence"]
        );
    }
}
