use anyhow::{Result, anyhow};
use chrono::Utc;
use log::{debug, error, info};
use smartcore::linalg::basic::matrix::DenseMatrix;
use smartcore::metrics::{accuracy, mean_absolute_error, mean_squared_error, r2};
use smartcore::model_selection::train_test_split;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio::sync::{mpsc, oneshot};

use crate::data::data_interfaces::DataMap;
use crate::data::requests::database::standart::{SQLStandart, is_derived_field};
use crate::engine::actors::prediction::PredictionsCommand;
use crate::engine::utils::colors::Fore;
use crate::engine::utils::config::config_types::{Config, MetricType};
use crate::models::SingleModelParams;
use crate::models::ensemble::Ensemble;
use crate::models::metrics::*;
use crate::models::{LayerParams, ModelParams};

pub trait ModelDependencies {
    fn get_name(&self) -> &str;
    fn get_symbol_columns(&self) -> &Option<Vec<String>>;
    fn change_symbol_columns(&mut self, symbol_columns: Option<Vec<String>>);
    fn get_config(&self) -> &Config;
    fn get_prediction_tx(&self) -> &Option<mpsc::Sender<PredictionsCommand>>;
    fn get_target_name(&self) -> &str;
    fn check_model_trained(&self) -> bool;
    fn get_standart(&self) -> &SQLStandart;
    fn get_pool(&self) -> Option<&PgPool>;
    fn get_accuracy(&self) -> Option<DataMap> {
        None
    }
}

#[async_trait::async_trait]
pub trait Model: ModelDependencies {
    fn load_data(&mut self, data: Vec<DataMap>) -> Result<(DenseMatrix<f64>, Vec<f64>)> {
        let n_samples = data.len();
        debug!("n_samples: {}", &n_samples);
        if n_samples == 0 {
            return Err(anyhow!("No data provided"));
        }

        let feature_columns = self.get_standart().features().to_vec();
        if feature_columns.is_empty() {
            return Err(anyhow!("SQLStandart has no feature columns"));
        }
        let feature_len = feature_columns.len();
        debug!("feature_len: {}", &feature_len);

        let symbols: Vec<&str> = data
            .iter()
            .map(|d| d.symbol.as_deref().unwrap_or(""))
            .collect();

        let unique_symbols: Vec<&str> = {
            let mut set = BTreeSet::new();
            symbols.iter().for_each(|s| {
                set.insert(*s);
            });
            set.into_iter().collect()
        };
        let n_symbols = unique_symbols.len();
        debug!("usymbols: {:?}, len: {}", &unique_symbols, &n_symbols);
        let symbol_to_idx: BTreeMap<&str, usize> = unique_symbols
            .iter()
            .enumerate()
            .map(|(i, &s)| (s, i))
            .collect();

        self.change_symbol_columns(Some(
            unique_symbols
                .iter()
                .map(|s| format!("symbol_name_{}", s))
                .collect(),
        ));

        let mut x_rows: Vec<Vec<f64>> = Vec::with_capacity(n_samples);
        let mut y_target: Vec<f64> = Vec::with_capacity(n_samples);
        let mut skipped_nan_features = 0;
        let mut skipped_nan_target = 0;

        for row in data.iter() {
            let target = row.get(self.get_target_name()).copied().unwrap_or(f64::NAN);
            // debug!("target: {} = {}", self.get_target_name(), &target);
            if target.is_nan() {
                skipped_nan_target += 1;
                continue;
            }

            let has_nan_features = feature_columns.iter().any(|column| match row.get(column) {
                Some(value) => value.is_nan(),
                None => true,
            });

            if has_nan_features {
                skipped_nan_features += 1;
                continue;
            }

            let mut full_row = vec![0.0; n_symbols + feature_len];

            if let Some(&idx) = symbol_to_idx.get(
                row.symbol
                    .as_ref()
                    .ok_or(anyhow!("Symbol is None"))?
                    .as_str(),
            ) {
                full_row[idx] = 1.0;
            }

            for (i, column) in feature_columns.iter().enumerate() {
                full_row[n_symbols + i] = *row
                    .get(column)
                    .ok_or_else(|| anyhow!("Feature '{}' is missing", column))?;
            }

            x_rows.push(full_row);
            y_target.push(target);
        }

        if self.get_config().prints.model.skipped_values {
            debug!(
                "{}[{}] Skipped rows: {} (NaN in target), {} (NaN in features)",
                Fore::Yellow.as_str(),
                Utc::now().format("%H:%M:%S"),
                skipped_nan_target,
                skipped_nan_features
            );
            debug!(
                "{}[{}] Remaining {} valid rows from {}",
                Fore::Green.as_str(),
                Utc::now().format("%H:%M:%S"),
                x_rows.len(),
                n_samples
            );
        }

        if x_rows.is_empty() {
            return Err(anyhow!("No valid data after removing NaN values"));
        }

        let n_features = n_symbols + feature_len;
        debug!("n_features: {}", &n_features);
        let mut flat_x = Vec::with_capacity(x_rows.len() * n_features);
        for row in x_rows.iter() {
            flat_x.extend(row);
        }

        let x = DenseMatrix::new(x_rows.len(), n_features, flat_x, false)
            .map_err(|e| anyhow!("Failed to create DenseMatrix for features: {}", e))?;

        Ok((x, y_target))
    }

    fn prepare_data(
        &mut self,
        x: DenseMatrix<f64>,
        y_target: Vec<f64>,
        train_ratio: f32,
    ) -> Result<(DenseMatrix<f64>, DenseMatrix<f64>, Vec<f64>, Vec<f64>)> {
        let (x_train, x_val, y_train, y_val) = train_test_split(
            &x,
            &y_target,
            train_ratio,
            true,
            Some(self.get_config().model.seed),
        );
        let (x_train, x_val) = self.normalize(x_train, x_val);

        Ok((x_train, x_val, y_train, y_val))
    }

    fn evaluate(&self, x_val: &DenseMatrix<f64>, y_val: &[f64]) -> Result<HashMap<String, f64>> {
        if !self.check_model_trained() {
            return Err(anyhow!("Model not trained yet"));
        }
        let proba = self
            .model_predict(x_val)
            .map_err(|e| anyhow!("Model prediction failed during evaluation: {}", e))?;
        let y_float: Vec<f64> = y_val.to_vec();

        let percent = percent_accuracy(&y_float, &proba);
        let mae = mean_absolute_error(&y_float, &proba);
        let mse = mean_squared_error(&y_float, &proba);
        let r2_score = r2(&y_float, &proba);
        let rmse = mean_squared_error(&y_float, &proba).sqrt();

        let metrics = HashMap::from([
            ("mae".to_string(), mae),
            ("mse".to_string(), mse),
            ("r2".to_string(), r2_score),
            ("rmse".to_string(), rmse),
            ("perc".to_string(), percent),
        ]);

        match self.get_config().model.metric {
            MetricType::RAll => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] MAE for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        mae
                    );
                    info!(
                        "{}[{}] MSE for {}: {:.3} (pp²)",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        mse
                    );
                    info!(
                        "{}[{}] R2 for {}: {:.3}",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        r2_score
                    );
                    info!(
                        "{}[{}] Acc at success percent {} for {}: {:.3}%",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_config().behaviour.success_percent,
                        self.get_name(),
                        percent * 100.0
                    );
                    info!(
                        "{}[{}] RMSE for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        rmse
                    );
                }
                percent
            }
            MetricType::Percent => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] Acc at percent {} for {}: {:.3}%",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_config().behaviour.success_percent,
                        self.get_name(),
                        percent * 100.0
                    );
                }
                percent
            }
            MetricType::MAE => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] MAE for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        mae
                    );
                }
                mae
            }
            MetricType::MSE => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] MSE for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        mse
                    );
                }
                mse
            }
            MetricType::R2 => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] R2 for {}: {:.3}",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        r2_score
                    );
                }
                r2_score
            }
            MetricType::RMSE => {
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] RMSE for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        rmse
                    );
                }
                rmse
            }
            MetricType::Acc => {
                let acc = accuracy(
                    &y_float.iter().map(|v| *v as i32).collect::<Vec<i32>>(),
                    &proba.iter().map(|v| *v as i32).collect::<Vec<i32>>(),
                );
                if self.get_config().prints.model.metrics {
                    info!(
                        "{}[{}] Accuracy for {}: {:.3} pp",
                        Fore::White.as_str(),
                        Utc::now().format("%H:%M:%S"),
                        self.get_name(),
                        acc
                    );
                }
                acc
            }
        };

        Ok(metrics)
    }

    async fn predict(&self, data: DataMap) -> Result<DataMap> {
        let symbol_name = data.symbol.clone().ok_or(anyhow!("Symbol is None"))?;
        let x = self
            .get_standart()
            .features()
            .iter()
            .map(|column| {
                data.get(column)
                    .copied()
                    .ok_or_else(|| anyhow!("Feature '{}' is missing in prediction data", column))
            })
            .collect::<Result<Vec<_>>>()?;

        let symbol_cols = self
            .get_symbol_columns()
            .clone()
            .ok_or_else(|| anyhow!("No symbol columns defined"))?;

        if !self.check_model_trained() {
            return Err(anyhow!("Model not trained yet"));
        }

        let mut input: Vec<f64> = Vec::with_capacity(symbol_cols.len() + x.len());

        let mut symbol_vec = vec![0.0; symbol_cols.len()];
        if let Some(idx) = symbol_cols
            .iter()
            .position(|col| col == &format!("symbol_name_{}", symbol_name))
        {
            symbol_vec[idx] = 1.0;
        }
        input.extend(symbol_vec);

        input.extend(x);

        let input_mat = DenseMatrix::new(1, input.len(), input, false)
            .map_err(|e| anyhow!("Failed to create DenseMatrix for prediction input: {}", e))?;
        let proba = self
            .model_predict(&input_mat)
            .map_err(|e| anyhow!("Model prediction failed: {}", e))?;

        if let Some(ptx) = self.get_prediction_tx().clone() {
            let (tx, rx) = oneshot::channel();

            if let Err(e) = ptx
                .send(PredictionsCommand::AddPrediction {
                    symbol: symbol_name.to_string(),
                    prediction: proba[0],
                    respond_to: tx,
                })
                .await
            {
                error!("Prediction channel closed: {}", e);
            } else {
                if let Err(e) = rx.await {
                    error!("Prediction response cancelled: {}", e);
                }
            }
        }

        Ok(DataMap::new(
            Some(symbol_name),
            BTreeMap::from([(self.get_target_name().to_string(), proba[0])]),
        ))
    }

    async fn train(&mut self) -> Result<Option<HashMap<String, f64>>> {
        let pool = self
            .get_pool()
            .ok_or_else(|| anyhow!("Pool is not available"))?;
        let data = self
            .get_standart()
            .select_all(pool)
            .await
            .map_err(|e| anyhow!("Failed to select data from database: {}", e))?;
        // debug!(
        //     "Data for train: {:#?}\nStandart: {:?}",
        //     &data[0],
        //     self.get_standart()
        // );
        let (x, y_target) = self
            .load_data(data)
            .map_err(|e| anyhow!("Failed to load data: {}", e))?;
        debug!("Data successfully loaded");
        let (x_train, x_val, y_train, y_val) = self
            .prepare_data(
                x,
                y_target,
                self.get_config().model.train_test_split.train_ratio,
            )
            .map_err(|e| anyhow!("Failed to prepare data: {}", e))?;
        debug!("Data successfully prepared");
        let result = self
            .model_fit(&x_train, &y_train, Some(&x_val), Some(&y_val))
            .map_err(|e| anyhow!("Model fitting failed: {}", e))?;
        debug!("Model trained successfully");
        Ok(result)
    }

    fn model_predict(&self, values: &DenseMatrix<f64>) -> Result<Vec<f64>>;

    fn model_fit(
        &mut self,
        x_train: &DenseMatrix<f64>,
        y_train: &Vec<f64>,
        x_val: Option<&DenseMatrix<f64>>,
        y_val: Option<&Vec<f64>>,
    ) -> Result<Option<HashMap<String, f64>>>;

    fn normalize(
        &self,
        x_train: DenseMatrix<f64>,
        x_val: DenseMatrix<f64>,
    ) -> (DenseMatrix<f64>, DenseMatrix<f64>) {
        (x_train, x_val)
    }

    async fn handle_mistakes(&mut self, true_data: DataMap, predicted_data: DataMap) -> Result<()>;
}

pub fn init_single_model(
    params: SingleModelParams,
    prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
    standart: SQLStandart,
    pool: PgPool,
) -> Box<dyn Model + Send + Sync> {
    let model: Box<dyn Model + Send + Sync> = match params {
        SingleModelParams::XGBoost {
            task_type,
            target_type,
            n_estimators,
            max_depth,
        } => Box::new(crate::models::xgboost::XGBoost::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            n_estimators,
            max_depth,
        )),
        SingleModelParams::RandomForest {
            task_type,
            target_type,
            n_trees,
            max_depth,
            min_samples_leaf,
            min_samples_split,
            m,
        } => Box::new(crate::models::randomforest::RandomForest::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            n_trees,
            max_depth,
            min_samples_leaf,
            min_samples_split,
            m,
        )),
        SingleModelParams::Linear {
            task_type,
            target_type,
            solver,
        } => Box::new(crate::models::linear::Linear::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            solver,
        )),
        SingleModelParams::Ridge {
            task_type,
            target_type,
            alpha,
            solver,
        } => Box::new(crate::models::ridge::Ridge::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            solver,
            alpha,
        )),
        SingleModelParams::DecisionTree {
            task_type,
            target_type,
            max_depth,
            min_samples_leaf,
            min_samples_split,
        } => Box::new(crate::models::decisiontree::DecisionTree::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            max_depth,
            min_samples_leaf,
            min_samples_split,
        )),
        SingleModelParams::KNN {
            task_type,
            target_type,
            algorithm,
            weight,
            k,
        } => Box::new(crate::models::knn::KNN::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            algorithm,
            weight,
            k,
        )),
        SingleModelParams::ExtraTrees {
            task_type,
            target_type,
            n_trees,
            max_depth,
            min_samples_leaf,
            min_samples_split,
            m,
        } => Box::new(crate::models::extratrees::ExtraTrees::new(
            prediction_tx,
            task_type,
            target_type,
            standart,
            pool,
            n_trees,
            max_depth,
            min_samples_leaf,
            min_samples_split,
            m,
        )),
    };
    model
}

pub fn init_ensemble_model(
    prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
    pool: PgPool,
    layers: Vec<LayerParams>,
    base_columns: Vec<String>,
) -> Box<dyn Model + Send + Sync> {
    Box::new(Ensemble::init(prediction_tx, pool, layers, base_columns))
}

/// Builds any configured model structure.
///
/// Base features are discovered from the database schema at runtime, so new
/// dataset fields — including every field declared by installed plugins — are
/// picked up without code changes. `excluded_targets` (model-configured
/// targets plus plugin-declared targets) and derived prediction/confidence
/// fields never enter the base feature set because they are produced by the
/// layers themselves.
pub async fn create_model(
    params: ModelParams,
    prediction_tx: Option<mpsc::Sender<PredictionsCommand>>,
    pool: PgPool,
    excluded_targets: &[String],
) -> Result<Box<dyn Model + Send + Sync>> {
    let targets = params.targets();
    let dataset_columns = SQLStandart::dataset_columns(&pool)
        .await
        .map_err(|e| anyhow!("Failed to inspect dataset columns: {}", e))?;

    let base_columns = dataset_columns
        .into_iter()
        .filter(|column| column != "id" && column != "symbol")
        .filter(|column| !targets.contains(column))
        .filter(|column| !excluded_targets.contains(column))
        .filter(|column| !is_derived_field(column))
        .collect::<Vec<_>>();

    let model: Box<dyn Model + Send + Sync> = match params {
        ModelParams::Ensemble { layers } => {
            init_ensemble_model(prediction_tx, pool, layers, base_columns)
        }
        ModelParams::Single { params } => {
            let target = params.target_name().to_string();
            let standart = SQLStandart::new(base_columns, vec![target]);
            init_single_model(params, prediction_tx, standart, pool)
        }
    };

    Ok(model)
}
