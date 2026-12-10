use anyhow::{Result, anyhow};
use log::{debug, info, warn};
use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

use crate::data::data_interfaces::{Candle, CandleWithTimestamp, DataMap};
use crate::data::requests::database::standart::SQLStandart;
use crate::engine::actors::plugin::{PluginCommand, split_declared};
use crate::engine::actors::chain::ChainCommand;
use crate::engine::actors::counter::CounterCommand;
use crate::engine::actors::model::ModelCommand;
use crate::engine::cycles::CyclePhase;
use crate::engine::cycles::manager::CycleError;
use crate::engine::cycles::traits::{
    Cycle, CycleGetters, CycleGettersForCycleWithModel, CycleWithModel,
};
use crate::engine::state::chain::Block;
use crate::engine::state::counters::SymbolCounters;
use crate::engine::utils::config::config_types::Config;
use crate::engine::utils::config::load_config::config;
use crate::engine::utils::config::load_env::load_env;
use crate::engine::utils::progress::{ProgressGuard, milestone_crossed};

/// Loader-with-model cycle: loads dataset rows while tracking prediction
/// accuracy against the live model. Feature/target knowledge comes entirely
/// from enabled plugins through the unified plugin interface.
pub struct LoaderWMCycle {
    pub symbol: String,
    last_candles: Option<DataMap>,
    last_predictions: Option<DataMap>,
    print_symbol: String,
    plugin_tx: mpsc::Sender<PluginCommand>,
    config: &'static Config,
    pool: PgPool,
    targets: Vec<String>,
    warmup: usize,
    /// Set for automatic training-data loading: persist rows even when
    /// `runtime.with_saves` is disabled.
    pub(crate) force_saves: bool,
}

impl CycleGetters for LoaderWMCycle {
    fn get_symbol(&self) -> &str {
        &self.symbol
    }

    fn get_print_symbol(&self) -> &str {
        &self.print_symbol
    }

    fn get_config(&self) -> &Config {
        self.config
    }
}

impl CycleGettersForCycleWithModel for LoaderWMCycle {
    fn get_pool(&self) -> &sqlx::PgPool {
        &self.pool
    }

    fn change_last_predictions(&mut self, predictions: DataMap) {
        self.last_predictions = Some(predictions);
    }
}

impl Cycle for LoaderWMCycle {}
impl CycleWithModel for LoaderWMCycle {}

impl LoaderWMCycle {
    fn new(
        symbol: String,
        plugin_tx: mpsc::Sender<PluginCommand>,
        pool: PgPool,
        config: &'static Config,
    ) -> Self {
        LoaderWMCycle {
            print_symbol: format!("{symbol}:"),
            symbol,
            last_candles: None,
            last_predictions: None,
            config,
            plugin_tx,
            pool,
            targets: Vec::new(),
            warmup: 0,
            force_saves: false,
        }
    }

    pub async fn init(symbol: String, plugin_tx: mpsc::Sender<PluginCommand>) -> Result<Self> {
        let pool = PgPool::connect(&load_env().database_url).await?;
        let config = config();
        if !config.runtime.with_saves {
            warn!("Loader must support saves!");
        }

        let overview = crate::engine::actors::plugin::plugin_overview(&plugin_tx).await?;

        Ok(Self {
            targets: overview.declared_targets,
            warmup: overview.warmup_window,
            ..Self::new(symbol, plugin_tx, pool, config)
        })
    }

    // --- Plugin communication ------------------------------------------------

    async fn command_result<T>(
        &self,
        send: impl FnOnce(oneshot::Sender<Result<T>>) -> PluginCommand,
    ) -> Result<T, CycleError> {
        let (tx, rx) = oneshot::channel();
        self.plugin_tx
            .send(send(tx))
            .await
            .map_err(|e| CycleError::AnyhowError(anyhow!(e)))?;

        rx.await
            .map_err(|e| CycleError::AnyhowError(anyhow!(e)))?
            .map_err(CycleError::AnyhowError)
    }

    async fn collect_latest(&self) -> Result<DataMap, CycleError> {
        let timeframe = self.config.exchange.timeframes.main_timeframe.clone();
        let symbol = self.symbol.clone();

        self.command_result(move |respond_to| PluginCommand::CollectLatest {
            symbol,
            timeframe,
            respond_to,
        })
        .await
    }

    async fn process_slice(&self, candles: Vec<CandleWithTimestamp>) -> Result<DataMap, CycleError> {
        let timeframe = self.config.exchange.timeframes.main_timeframe.clone();
        let symbol = self.symbol.clone();

        self.command_result(move |respond_to| PluginCommand::ProcessSlice {
            symbol,
            timeframe,
            candles,
            respond_to,
        })
        .await
    }

    async fn fetch_candles(&self, limit: Option<usize>) -> Result<Vec<CandleWithTimestamp>, CycleError> {
        let timeframe = self.config.exchange.timeframes.main_timeframe.clone();
        let symbol = self.symbol.clone();

        self.command_result(move |respond_to| PluginCommand::FetchCandles {
            symbol,
            timeframe,
            limit,
            respond_to,
        })
        .await
    }

    async fn check_symbol(&self) -> Result<bool, CycleError> {
        let symbol = self.symbol.clone();

        match self
            .command_result(move |respond_to| PluginCommand::CheckSymbol { symbol, respond_to })
            .await
        {
            Ok(()) => Ok(true),
            Err(CycleError::AnyhowError(error)) => {
                // Log the underlying reason: an unreachable exchange service
                // and a genuinely unknown symbol produce very different
                // operator actions but both surface here.
                warn!("{} Symbol check failed: {error}", self.print_symbol);
                Ok(false)
            }
            Err(other) => Err(other),
        }
    }

    // --- Cycles ----------------------------------------------------------------

    pub async fn run(
        mut self,
        counter_tx: &mpsc::Sender<CounterCommand>,
        model_tx: Option<&mpsc::Sender<ModelCommand>>,
        chain_tx: Option<&mpsc::Sender<ChainCommand>>,
    ) -> Result<(), CycleError> {
        if !self.check_symbol().await? {
            return Err(CycleError::SymbolDoesNotExist);
        }

        let mut phase = CyclePhase::Warmup;
        let mut prediction: Option<f64> = None;

        loop {
            self.wait_for_next_interval().await?;

            let collected = self.collect_latest().await?;
            let (features, targets) = split_declared(collected, &self.targets);

            if let CyclePhase::Active = phase {
                let Some(prediction_target) = self.config.resolved_prediction_target() else {
                    return Err(CycleError::AnyhowError(anyhow!(
                        "Prediction target is not configured and the model declares no targets"
                    )));
                };
                let target = targets
                    .get(&prediction_target)
                    .ok_or_else(|| {
                        anyhow!("Prediction target '{prediction_target}' is missing in collected data")
                    })?;
                let percent = ((target.clone() - prediction.unwrap()) / target.clone()).abs();

                if self.config.prints.cycle.target {
                    debug!(
                        "{} Pred: {:.5} | Target: {:.5} | Percent {:.5}",
                        self.print_symbol,
                        prediction.unwrap(),
                        target,
                        percent
                    );
                }

                self.update_counters(percent, counter_tx).await;

                let last_candles = self.last_candles.clone().unwrap();
                let last_predictions = self.last_predictions.clone().unwrap();

                let accuracy = if let Some(mtx) = model_tx {
                    let (tx, rx) = oneshot::channel();
                    let _ = mtx.send(ModelCommand::GetAccuracy { respond_to: tx }).await;
                    rx.await.map_err(|e| anyhow!(e))?
                } else {
                    return Err(CycleError::AnyhowError(anyhow!(
                        "Model is not initialized!"
                    )));
                };
                let summary_data = {
                    if let Some(acc) = accuracy {
                        last_candles + acc + targets.clone()
                    } else {
                        last_candles + targets.clone()
                    }
                };

                self.handle_mistake(summary_data, last_predictions, counter_tx, model_tx)
                    .await?;

                if let Some(ctx) = chain_tx {
                    let recent = self.fetch_candles(Some(self.warmup.max(1))).await?;
                    if let Some(last) = recent.last() {
                        let block = Block::new(
                            self.last_predictions.clone().unwrap().to_hashmap(),
                            targets.clone().to_hashmap(),
                            Candle {
                                open: last.open,
                                high: last.high,
                                low: last.low,
                                close: last.close,
                                volume: last.volume,
                            },
                        );

                        let (tx, rx) = oneshot::channel();
                        let _ = ctx
                            .send(ChainCommand::AddBlock {
                                symbol: self.get_symbol().to_string(),
                                block,
                                respond_to: tx,
                            })
                            .await;
                        let _ = rx.await;
                    }
                }
            }

            let candles_to_pred = features.clone();

            prediction = if let Some(mtx) = model_tx {
                Some(self.predict(candles_to_pred, mtx).await.unwrap())
            } else {
                None
            };
            phase = CyclePhase::Active;
            if let Some(pred) = prediction {
                self.log_prediction(pred);
            }
            self.last_candles = Some(features);

            if self.config.prints.cycle.accuracy {
                self.print_accuracy(counter_tx).await;
            }
        }
    }

    pub async fn run_backtest(
        mut self,
        model_tx: Option<&mpsc::Sender<ModelCommand>>,
        chain_tx: Option<&mpsc::Sender<ChainCommand>>,
    ) -> Result<(), CycleError> {
        if !self.check_symbol().await? {
            return Err(CycleError::SymbolDoesNotExist);
        }

        let mut phase = CyclePhase::Warmup;
        let mut prediction: Option<f64> = None;

        info!("{} Backtest has started!", self.print_symbol);

        let all_candles = self.fetch_candles(Some(1000)).await?;
        info!(
            "{} Fetched {} candles from the exchange",
            self.print_symbol,
            all_candles.len()
        );

        if all_candles.len() <= self.warmup + 1 {
            return Err(CycleError::AnyhowError(anyhow!(
                "not enough candles for backtest: {} fetched, warm-up requires more than {}",
                all_candles.len(),
                self.warmup
            )));
        }

        let total = all_candles.len() - 1 - self.warmup;

        let mut counter: SymbolCounters<f64> = SymbolCounters::new(total);

        let saves_enabled = self.config.runtime.with_saves || self.force_saves;
        info!(
            "{} Processing {} rows (warm-up: {} candles){}",
            self.print_symbol,
            total,
            self.warmup,
            if saves_enabled { "" } else { "; saves are disabled, rows will not be written" }
        );

        // Shared across all concurrent cycles so bars never overwrite each
        // other; the guard clears the bar even when an error aborts the loop.
        let progress = ProgressGuard::new(total as u64, self.symbol.clone());
        let mut last_milestone = 0u64;
        let mut processed_rows = 0usize;
        let mut saved_rows = 0usize;

        for i in self.warmup..all_candles.len() - 1 {
            let start = i.saturating_sub(self.warmup);
            let window = all_candles[start..i].to_vec();

            let processed = self.process_slice(window.clone()).await?;
            let (features, targets) = split_declared(processed, &self.targets);

            if let CyclePhase::Active = phase {
                let last_candles = self.last_candles.clone().unwrap();

                let accuracy = if let Some(mtx) = model_tx {
                    let (tx, rx) = oneshot::channel();
                    let _ = mtx.send(ModelCommand::GetAccuracy { respond_to: tx }).await;
                    rx.await.map_err(|e| anyhow!(e))?
                } else {
                    Some(DataMap::generate_accuracy(
                        &self.config.model.params.intermediate_targets(),
                    ))
                };

                let Some(prediction_target) = self.config.resolved_prediction_target() else {
                    return Err(CycleError::AnyhowError(anyhow!(
                        "Prediction target is not configured and the model declares no targets"
                    )));
                };
                let target = targets
                    .get(&prediction_target)
                    .ok_or_else(|| {
                        anyhow!("Prediction target '{prediction_target}' is missing in collected data")
                    })?;
                if let Some(pred) = prediction {
                    let percent = ((target.clone() - pred) / target.clone()).abs();
                    debug!("{}", percent);

                    counter.push(percent);
                }
                let summary_data = {
                    let mut base = last_candles.clone() + targets.clone();
                    if let Some(acc) = accuracy {
                        base = base + acc;
                    }
                    if let Some(preds) = self.last_predictions.clone() {
                        base = base + preds.prediction_features()

                        // Use only derived prediction/confidence fields
                    } else {
                        // Only intermediate layers persist `<target>_pred`
                        // fields, so final targets are excluded here.
                        let intermediate = self.config.model.params.intermediate_targets();
                        base = base
                            + DataMap::generate_predictions(&targets.only_targets(&intermediate))
                    }
                    base
                };

                // Inline copy of handle_mistake method
                if saves_enabled {
                    SQLStandart::insert_row(&self.pool, summary_data).await?;
                    saved_rows += 1;
                }

                if self.config.runtime.with_training && let Some(mtx) = model_tx {
                    let shifted_acc = counter.get_shifted_accuracy(3);
                    if shifted_acc.unwrap_or(0.0) == 0.0 {
                        let (tx, rx) = oneshot::channel();
                        let last_predictions = self.last_predictions.clone().unwrap();
                        let _ = mtx
                            .send(ModelCommand::HandleMistakes {
                                true_data: targets.clone(),
                                predicted_data: last_predictions,
                                respond_to: tx,
                            })
                            .await;
                        let _ = rx.await;
                    }
                }

                if let Some(ctx) = chain_tx {
                    let last = window.last().expect("non-empty window");
                    let block = Block::new(
                        self.last_predictions.clone().unwrap().to_hashmap(),
                        targets.clone().to_hashmap(),
                        Candle {
                            open: last.open,
                            high: last.high,
                            low: last.low,
                            close: last.close,
                            volume: last.volume,
                        },
                    );

                    let (tx, rx) = oneshot::channel();
                    let _ = ctx
                        .send(ChainCommand::AddBlock {
                            symbol: self.get_symbol().to_string(),
                            block,
                            respond_to: tx,
                        })
                        .await;
                    let _ = rx.await;
                }
            }

            let candles_to_pred = features.clone();

            prediction = if let Some(mtx) = model_tx {
                Some(self.predict(candles_to_pred, mtx).await.unwrap())
            } else {
                None
            };

            phase = CyclePhase::Active;
            self.last_candles = Some(features);
            processed_rows += 1;
            progress.bar().inc(1);

            if milestone_crossed(progress.position(), total as u64, &mut last_milestone) {
                info!(
                    "{} Progress: {}/{} rows ({}%), saved: {}",
                    self.print_symbol,
                    progress.position(),
                    total,
                    progress.position() * 100 / total as u64,
                    saved_rows
                );
            }
        }

        progress.finish();

        info!(
            "{} Backtest has finished! Processed {} rows, saved {}",
            self.print_symbol, processed_rows, saved_rows
        );

        if let Some(ctx) = chain_tx {
            let (tx, rx) = oneshot::channel();
            ctx.send(ChainCommand::SavePlots {
                symbol: self.symbol.clone(),
                respond_to: tx,
            })
            .await
            .map_err(|e| CycleError::AnyhowError(anyhow!(e)))?;
            let _ = rx.await;
        }

        tokio::time::sleep(Duration::from_secs(1)).await;

        info!(
            "{} Percent accuracy: {:.3}%",
            self.print_symbol,
            counter.get_accuracy()
        );
        Ok(())
    }
}