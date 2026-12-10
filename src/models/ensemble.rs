use anyhow::{Result, anyhow};
use log::{debug, info};
use smartcore::linalg::basic::matrix::DenseMatrix;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use tokio::sync::mpsc::Sender;
use tokio::sync::{mpsc, oneshot};

use crate::data::data_interfaces::DataMap;
use crate::data::requests::database::standart::{
    SQLStandart, get_confidence_name, get_prediction_name,
};
use crate::engine::actors::model::{ModelActor, ModelCommand};
use crate::engine::actors::prediction::PredictionsCommand;
use crate::engine::state::counters::Counters;
use crate::engine::utils::config::config_types::Config;
use crate::engine::utils::config::load_config::config;
use crate::models::LayerFeatures;
use crate::models::LayerParams;
use crate::models::layers::resolve_layer_standards;
use crate::models::model::{Model, ModelDependencies, init_single_model};

pub struct ModelEntry {
    pub target: String,
    pub tx: Sender<ModelCommand>,
}

impl ModelEntry {
    pub fn new(target: impl Into<String>, tx: Sender<ModelCommand>) -> Self {
        Self {
            target: target.into(),
            tx,
        }
    }
}

/// A dynamic layer: a named standard plus any number of models.
pub struct EnsembleLayer {
    pub name: String,
    pub standart: SQLStandart,
    pub models: Vec<ModelEntry>,
    /// Selectors used to rebuild `standart` when the topology changes.
    pub features: LayerFeatures,
}

#[allow(dead_code)]
impl EnsembleLayer {
    pub fn new(name: impl Into<String>, standart: SQLStandart, models: Vec<ModelEntry>) -> Self {
        Self {
            name: name.into(),
            standart,
            models,
            features: LayerFeatures::default(),
        }
    }

    /// Updates the feature selectors of this layer.
    pub fn set_features(&mut self, features: LayerFeatures) {
        self.features = features;
    }

    pub fn targets(&self) -> Vec<String> {
        self.models
            .iter()
            .map(|model| model.target.clone())
            .collect()
    }

    /// Fields produced by this layer and consumed by later layers.
    pub fn output_fields(&self) -> Vec<String> {
        self.standart.output_fields()
    }

    pub fn find_model(&self, target: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|model| model.target == target)
    }

    pub fn find_model_mut(&mut self, target: &str) -> Option<&mut ModelEntry> {
        self.models.iter_mut().find(|model| model.target == target)
    }

    pub fn add_model(&mut self, model: ModelEntry) -> Result<()> {
        if self.find_model(&model.target).is_some() {
            return Err(anyhow!(
                "Layer '{}' already contains a model for target '{}'",
                self.name,
                model.target
            ));
        }
        self.standart.add_target(model.target.clone());
        self.models.push(model);
        Ok(())
    }

    pub fn remove_model(&mut self, target: &str) -> Option<ModelEntry> {
        let position = self
            .models
            .iter()
            .position(|model| model.target == target)?;
        self.standart.remove_target(target);
        Some(self.models.remove(position))
    }

    pub fn replace_model(&mut self, model: ModelEntry) -> Result<Option<ModelEntry>> {
        if let Some(existing) = self.find_model_mut(&model.target) {
            let previous = std::mem::replace(existing, model);
            Ok(Some(previous))
        } else {
            self.add_model(model)?;
            Ok(None)
        }
    }
}

/// Ordered collection of layers with dynamic CRUD operations.
pub struct LayerSet {
    layers: Vec<EnsembleLayer>,
}

impl Default for LayerSet {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl LayerSet {
    pub fn new() -> Self {
        Self { layers: Vec::new() }
    }

    pub fn layers(&self) -> &[EnsembleLayer] {
        &self.layers
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    pub fn get_layer(&self, name: &str) -> Option<&EnsembleLayer> {
        self.layers.iter().find(|layer| layer.name == name)
    }

    pub fn get_layer_mut(&mut self, name: &str) -> Option<&mut EnsembleLayer> {
        self.layers.iter_mut().find(|layer| layer.name == name)
    }

    pub fn add_layer(&mut self, layer: EnsembleLayer) -> Result<()> {
        if self.get_layer(&layer.name).is_some() {
            return Err(anyhow!("Layer '{}' already exists", layer.name));
        }
        self.layers.push(layer);
        Ok(())
    }

    /// Adds or replaces a layer while preserving its position.
    pub fn upsert_layer(&mut self, layer: EnsembleLayer) -> Option<EnsembleLayer> {
        if let Some(existing) = self.get_layer_mut(&layer.name) {
            Some(std::mem::replace(existing, layer))
        } else {
            self.layers.push(layer);
            None
        }
    }

    pub fn remove_layer(&mut self, name: &str) -> Option<EnsembleLayer> {
        let position = self.layers.iter().position(|layer| layer.name == name)?;
        Some(self.layers.remove(position))
    }

    pub fn replace_layer(&mut self, layer: EnsembleLayer) -> Result<()> {
        let existing = self
            .get_layer_mut(&layer.name)
            .ok_or_else(|| anyhow!("Layer '{}' does not exist", layer.name))?;
        *existing = layer;
        Ok(())
    }

    pub fn find_model(&self, target: &str) -> Option<&ModelEntry> {
        self.layers
            .iter()
            .find_map(|layer| layer.find_model(target))
    }

    pub fn add_model(&mut self, layer_name: &str, model: ModelEntry) -> Result<()> {
        let layer = self
            .get_layer_mut(layer_name)
            .ok_or_else(|| anyhow!("Layer '{}' does not exist", layer_name))?;
        layer.add_model(model)
    }

    pub fn remove_model(&mut self, layer_name: &str, target: &str) -> Option<ModelEntry> {
        self.get_layer_mut(layer_name)?.remove_model(target)
    }

    pub fn targets(&self) -> Vec<String> {
        self.layers
            .iter()
            .flat_map(|layer| layer.targets())
            .collect()
    }

    pub fn final_targets(&self) -> Vec<String> {
        self.layers
            .last()
            .map(|layer| layer.targets())
            .unwrap_or_default()
    }

    pub fn final_target(&self) -> Option<&str> {
        self.layers
            .last()
            .and_then(|layer| layer.models.first())
            .map(|model| model.target.as_str())
    }

    /// Rebuilds every layer standard from the stored feature selectors.
    ///
    /// Call this after adding, removing or replacing a layer/model so that
    /// downstream layers pick up the new outputs automatically.
    pub fn refresh_standards(&mut self, base_columns: &[String]) {
        let mut previous_outputs: Vec<String> = Vec::new();
        let mut all_previous_outputs: Vec<String> = Vec::new();

        for layer in &mut self.layers {
            let features =
                layer
                    .features
                    .resolve(base_columns, &previous_outputs, &all_previous_outputs);
            layer.standart = SQLStandart::new(features, layer.targets());

            let outputs = layer.standart.output_fields();
            previous_outputs = outputs.clone();
            all_previous_outputs.extend(outputs);
        }
    }
}

/// Applies the uniform three-field convention for one model output.
///
/// Every target `T` produces `T_pred` and `T_confidence`. Final-layer
/// predictions additionally keep the raw target name `T` so callers can
/// read the configured prediction target directly.
fn merge_predictions(
    predictions: &mut DataMap,
    data: &mut DataMap,
    key: &str,
    value: f64,
    is_final_layer: bool,
    counters: &Counters,
) {
    if is_final_layer {
        predictions.insert(key.to_string(), value);
        data.insert(key.to_string(), value);
    }

    let confidence = counters
        .get_option(key)
        .map(|counter| counter.get_accuracy())
        .unwrap_or(100.0);

    let prediction_name = get_prediction_name(key);
    predictions.insert(prediction_name.clone(), value);
    data.insert(prediction_name, value);
    data.insert(get_confidence_name(key), confidence);
}

/// An ensemble that combines an arbitrary number of layers and models.
///
/// Each model has its own error counter keyed by target, and every layer also
/// has an independent aggregate error counter. Layer/model topology can be
/// changed at runtime through the `LayerSet` accessors.
pub struct Ensemble {
    layers: LayerSet,
    counters: Counters,
    layer_counters: Counters,
    name: String,
    config: &'static Config,
    prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
    standart: SQLStandart,
}

#[allow(dead_code)]
impl Ensemble {
    pub fn from_layers(
        layers: LayerSet,
        prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
        config: &'static Config,
    ) -> Self {
        Self {
            layers,
            counters: Counters::new(config.behaviour.accuracy_capacity),
            layer_counters: Counters::new(config.behaviour.accuracy_capacity),
            name: "Ensemble".to_string(),
            config,
            prediction_tx,
            standart: SQLStandart::empty(),
        }
    }

    /// Builds the ensemble from configuration and dynamically discovered base
    /// features.
    ///
    /// Layer standards are resolved by [`resolve_layer_standards`], so adding
    /// a new model type only requires a small change in the model factory.
    pub fn init(
        prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
        pool: PgPool,
        layers: Vec<LayerParams>,
        base_columns: Vec<String>,
    ) -> Self {
        let standards = resolve_layer_standards(&layers, &base_columns);
        let mut layer_set = LayerSet::new();

        for (layer_params, resolved) in layers.into_iter().zip(standards) {
            let features = layer_params.features.clone();
            let mut models = Vec::with_capacity(layer_params.models.len());

            for params in layer_params.models {
                let target = params.target_name().to_string();
                let kind = params.kind_name();
                info!(
                    "[Ensemble::init] Layer '{}' -> model '{}' ({})",
                    layer_params.name, target, kind
                );
                let model =
                    init_single_model(params, None, resolved.standart.clone(), pool.clone());
                let (actor, tx) = ModelActor::new(model);
                tokio::spawn(actor.run());
                models.push(ModelEntry::new(target, tx));
            }

            let mut layer = EnsembleLayer::new(resolved.name, resolved.standart, models);
            layer.set_features(features);
            if let Err(error) = layer_set.add_layer(layer) {
                info!("[Ensemble::init] {}", error);
            }
        }

        Self::from_layers(layer_set, prediction_tx, config())
    }

    pub fn layers(&self) -> &[EnsembleLayer] {
        self.layers.layers()
    }

    pub fn layer_set(&self) -> &LayerSet {
        &self.layers
    }

    pub fn layer_set_mut(&mut self) -> &mut LayerSet {
        &mut self.layers
    }

    pub fn add_layer(&mut self, layer: EnsembleLayer) -> Result<()> {
        self.layers.add_layer(layer)
    }

    pub fn remove_layer(&mut self, name: &str) -> Option<EnsembleLayer> {
        self.layers.remove_layer(name)
    }

    pub fn replace_layer(&mut self, layer: EnsembleLayer) -> Result<()> {
        self.layers.replace_layer(layer)
    }

    pub fn add_model(&mut self, layer_name: &str, model: ModelEntry) -> Result<()> {
        self.layers.add_model(layer_name, model)
    }

    pub fn remove_model(&mut self, layer_name: &str, target: &str) -> Option<ModelEntry> {
        self.layers.remove_model(layer_name, target)
    }

    /// Recomputes all layer standards after a topology change.
    pub fn refresh_standards(&mut self, base_columns: &[String]) {
        self.layers.refresh_standards(base_columns);
    }

    fn get_model_by_name(&self, name: &str) -> Option<&ModelEntry> {
        self.layers.find_model(name)
    }

    fn prediction_target(&self) -> &str {
        // Optional setting: an unconfigured target simply resolves to an
        // empty name here; ensemble training itself is driven by the layer
        // standards, never by this accessor.
        self.config.runtime.prediction_target.as_deref().unwrap_or("")
    }
}

impl ModelDependencies for Ensemble {
    fn change_symbol_columns(&mut self, _: Option<Vec<String>>) {}
    fn check_model_trained(&self) -> bool {
        true
    }
    fn get_config(&self) -> &Config {
        self.config
    }
    fn get_name(&self) -> &str {
        &self.name
    }
    fn get_prediction_tx(&self) -> &Option<mpsc::Sender<PredictionsCommand>> {
        &self.prediction_tx
    }
    fn get_symbol_columns(&self) -> &Option<Vec<String>> {
        &None
    }
    fn get_target_name(&self) -> &str {
        self.prediction_target()
    }
    fn get_standart(&self) -> &SQLStandart {
        &self.standart
    }
    fn get_pool(&self) -> Option<&PgPool> {
        None
    }

    fn get_accuracy(&self) -> Option<DataMap> {
        let mut accs = BTreeMap::new();
        let final_targets = self.layers.final_targets();

        self.counters.symbols.iter().for_each(|(target, counter)| {
            debug!("acc: {}", target.as_str());
            if !final_targets.contains(target) {
                accs.insert(get_confidence_name(target), counter.get_accuracy());
            }
        });

        // Layer accuracy is intentionally not part of the persisted accuracy
        // map: only `<target>_confidence` fields exist in the dataset. Layer
        // metrics are available through `layer_accuracies`.
        Some(DataMap::new(None, accs))
    }
}

impl Ensemble {
    /// Independent aggregate accuracy for every layer, keyed by layer name.
    #[allow(dead_code)]
    pub fn layer_accuracies(&self) -> BTreeMap<String, f64> {
        self.layer_counters
            .symbols
            .iter()
            .map(|(layer, counter)| (layer.clone(), counter.get_accuracy()))
            .collect()
    }
}

#[async_trait::async_trait]
impl Model for Ensemble {
    fn model_fit(
        &mut self,
        _: &DenseMatrix<f64>,
        _: &Vec<f64>,
        _: Option<&DenseMatrix<f64>>,
        _: Option<&Vec<f64>>,
    ) -> Result<Option<HashMap<String, f64>>> {
        Err(anyhow!("not implemented!"))
    }

    fn model_predict(&self, _: &DenseMatrix<f64>) -> Result<Vec<f64>> {
        Err(anyhow!("not implemented!"))
    }

    async fn train(&mut self) -> Result<Option<HashMap<String, f64>>> {
        for layer in self.layers.layers() {
            for model in &layer.models {
                info!(
                    "[Ensemble::train] Sending Train to layer '{}' model '{}'",
                    layer.name, model.target
                );
                let (tx, rx) = oneshot::channel();

                model
                    .tx
                    .send(ModelCommand::Train { respond_to: tx })
                    .await
                    .map_err(|e| {
                        anyhow!(
                            "[Ensemble::train] Failed to send Train to '{}'/'{}': {}",
                            layer.name,
                            model.target,
                            e
                        )
                    })?;

                let result = rx.await.map_err(|e| {
                    anyhow!(
                        "[Ensemble::train] Channel closed for '{}'/'{}' (recv error: {})",
                        layer.name,
                        model.target,
                        e
                    )
                })?;

                result.map_err(|e| {
                    anyhow!(
                        "[Ensemble::train] Model '{}'/'{}' training failed: {}",
                        layer.name,
                        model.target,
                        e
                    )
                })?;

                info!(
                    "[Ensemble::train] Model '{}'/'{}' trained successfully",
                    layer.name, model.target
                );
            }
        }

        info!("[Ensemble::train] All models trained successfully");
        Ok(None)
    }

    async fn predict(&self, data: DataMap) -> Result<DataMap> {
        let mut data = data;
        let mut predictions = DataMap::new(data.symbol.clone(), BTreeMap::new());
        let layer_count = self.layers.len();

        for (index, layer) in self.layers.layers().iter().enumerate() {
            let input = data.to_standart(&layer.standart);
            let is_final_layer = index + 1 == layer_count;

            for model in &layer.models {
                let (tx, rx) = oneshot::channel();

                model
                    .tx
                    .send(ModelCommand::Predict {
                        data: input.clone(),
                        respond_to: tx,
                    })
                    .await
                    .map_err(|e| {
                        anyhow!(
                            "[Ensemble::predict] Failed to send Predict to '{}'/'{}': {}",
                            layer.name,
                            model.target,
                            e
                        )
                    })?;

                let result = rx.await.map_err(|e| {
                    anyhow!(
                        "[Ensemble::predict] Channel closed for '{}'/'{}' (recv error: {})",
                        layer.name,
                        model.target,
                        e
                    )
                })?;

                for (key, value) in result.get_data().iter() {
                    merge_predictions(
                        &mut predictions,
                        &mut data,
                        key,
                        *value,
                        is_final_layer,
                        &self.counters,
                    );
                }
            }
        }

        Ok(predictions)
    }

    async fn handle_mistakes(&mut self, true_data: DataMap, predicted_data: DataMap) -> Result<()> {
        for (key, value) in true_data.get_data().iter() {
            let prediction_name = get_prediction_name(key);
            let predicted = predicted_data
                .get(key)
                .or_else(|| predicted_data.get(&prediction_name));

            if let Some(predicted) = predicted {
                let percent = ((value.clone() - predicted.clone()) / value.clone()).abs();
                self.counters.get_mut(key).push(percent);

                if percent > self.config.behaviour.success_percent {
                    let model = self.get_model_by_name(key).ok_or_else(|| {
                        anyhow!("Model with target '{}' not found in any layer", key)
                    })?;
                    let (tx, rx) = oneshot::channel();
                    model
                        .tx
                        .send(ModelCommand::HandleMistakes {
                            true_data: true_data.clone(),
                            predicted_data: predicted_data.clone(),
                            respond_to: tx,
                        })
                        .await
                        .map_err(|e| {
                            anyhow!(
                                "[Ensemble::handle_mistakes] Failed to send HandleMistakes to '{}': {}",
                                key,
                                e
                            )
                        })?;
                    let rx_result = rx.await.map_err(|e| {
                        anyhow!(
                            "[Ensemble::handle_mistakes] Channel closed for '{}' (recv error: {})",
                            key,
                            e
                        )
                    })?;
                    rx_result.map_err(|e| {
                        anyhow!(
                            "[Ensemble::handle_mistakes] Model '{}' HandleMistakes failed: {}",
                            key,
                            e
                        )
                    })?;
                }
            }
        }

        // Independent error contribution per layer. The layer aggregate is the
        // mean relative error of all of its models that are present in both
        // maps, so removing/adding models automatically changes the aggregate.
        for layer in self.layers.layers() {
            let mut sum = 0.0;
            let mut count = 0usize;

            for model in &layer.models {
                let prediction_name = get_prediction_name(&model.target);
                let predicted = predicted_data
                    .get(&model.target)
                    .or_else(|| predicted_data.get(&prediction_name));

                if let (Some(truth), Some(prediction)) = (true_data.get(&model.target), predicted) {
                    if *truth != 0.0 {
                        sum += ((truth - prediction) / truth).abs();
                        count += 1;
                    }
                }
            }

            if count > 0 {
                self.layer_counters
                    .get_mut(&layer.name)
                    .push(sum / count as f64);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx() -> Sender<ModelCommand> {
        mpsc::channel(1).0
    }

    fn layer(name: &str, targets: &[&str]) -> EnsembleLayer {
        EnsembleLayer::new(
            name,
            SQLStandart::new(Vec::<String>::new(), targets.iter().copied()),
            targets
                .iter()
                .map(|target| ModelEntry::new(*target, tx()))
                .collect(),
        )
    }

    #[test]
    fn layers_and_models_can_be_added_removed_and_modified() {
        let mut set = LayerSet::new();
        set.add_layer(layer("first", &["alpha", "beta"])).unwrap();
        set.add_layer(layer("second", &["gamma"])).unwrap();

        assert_eq!(set.targets(), ["alpha", "beta", "gamma"]);
        assert_eq!(set.final_targets(), ["gamma"]);

        set.add_model("second", ModelEntry::new("delta", tx()))
            .unwrap();
        assert_eq!(set.targets(), ["alpha", "beta", "gamma", "delta"]);

        let removed = set.remove_model("first", "alpha");
        assert!(removed.is_some());
        assert_eq!(set.targets(), ["beta", "gamma", "delta"]);

        let replacement = EnsembleLayer::new(
            "second",
            SQLStandart::new(Vec::<String>::new(), ["omega"]),
            vec![ModelEntry::new("omega", tx())],
        );
        set.upsert_layer(replacement);
        assert_eq!(set.targets(), ["beta", "omega"]);
        assert_eq!(set.len(), 2);

        let removed_layer = set.remove_layer("first");
        assert!(removed_layer.is_some());
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn duplicate_layers_and_models_are_rejected() {
        let mut set = LayerSet::new();
        set.add_layer(layer("first", &["alpha"])).unwrap();

        assert!(set.add_layer(layer("first", &["beta"])).is_err());
        assert!(
            set.add_model("first", ModelEntry::new("alpha", tx()))
                .is_err()
        );
    }

    #[test]
    fn layer_outputs_are_derived_from_targets() {
        let layer = layer("first", &["alpha", "beta"]);
        assert_eq!(
            layer.output_fields(),
            [
                "alpha_pred",
                "alpha_confidence",
                "beta_pred",
                "beta_confidence"
            ]
        );
    }

    #[test]
    fn every_target_produces_the_three_field_convention() {
        let mut counters = Counters::new(4);
        counters.get_mut("alpha").push(0.2); // one sample -> 20% accuracy

        let mut predictions = DataMap::new(None, BTreeMap::new());
        let mut data = DataMap::new(None, BTreeMap::new());

        // Intermediate layer: derived pair only, confidence from counters.
        merge_predictions(&mut predictions, &mut data, "alpha", 1.5, false, &counters);
        assert_eq!(data.get("alpha_pred"), Some(&1.5));
        assert_eq!(data.get("alpha_confidence"), Some(&20.0));
        assert!(data.get("alpha").is_none());

        // Final layer: raw target name kept *plus* the same derived pair.
        merge_predictions(&mut predictions, &mut data, "omega", 2.5, true, &counters);
        assert_eq!(data.get("omega"), Some(&2.5));
        assert_eq!(data.get("omega_pred"), Some(&2.5));
        // No counter history for a fresh target -> neutral default.
        assert_eq!(data.get("omega_confidence"), Some(&100.0));

        // Both conventions flow into the prediction map as well.
        assert_eq!(predictions.get("alpha_pred"), Some(&1.5));
        assert_eq!(predictions.get("omega"), Some(&2.5));
        assert_eq!(predictions.get("omega_pred"), Some(&2.5));
    }

    #[test]
    fn refreshing_standards_propagates_topology_changes() {
        let mut first = EnsembleLayer::new(
            "first",
            SQLStandart::new(["base_field"], ["alpha"]),
            vec![ModelEntry::new("alpha", tx())],
        );
        first.set_features(LayerFeatures {
            base: true,
            previous: false,
            all_previous: false,
            explicit: Vec::new(),
        });

        let mut second = EnsembleLayer::new(
            "second",
            SQLStandart::empty(),
            vec![ModelEntry::new("beta", tx())],
        );
        second.set_features(LayerFeatures {
            base: false,
            previous: true,
            all_previous: false,
            explicit: Vec::new(),
        });

        let mut set = LayerSet::new();
        set.add_layer(first).unwrap();
        set.add_layer(second).unwrap();

        let base_columns = vec!["base_field".to_string()];
        set.refresh_standards(&base_columns);

        assert_eq!(
            set.get_layer("second").unwrap().standart.features(),
            ["alpha_pred", "alpha_confidence"]
        );

        // Adding a model to an earlier layer must flow into later layers.
        set.add_model("first", ModelEntry::new("gamma", tx()))
            .unwrap();
        set.refresh_standards(&base_columns);

        assert_eq!(
            set.get_layer("second").unwrap().standart.features(),
            [
                "alpha_pred",
                "alpha_confidence",
                "gamma_pred",
                "gamma_confidence"
            ]
        );
    }
}
