use anyhow::{Result, anyhow};
use log::{debug, info, warn};
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};

use crate::data::data_interfaces::{CandleWithTimestamp, DataMap};
use crate::data::requests::database::standart::SQLStandart;
use crate::engine::actors::plugin::{PluginCommand, PluginOverview, split_declared};
use crate::engine::cycles::CyclePhase;
use crate::engine::cycles::manager::CycleError;
use crate::engine::cycles::traits::{Cycle, CycleGetters};
use crate::engine::utils::config::config_types::Config;
use crate::engine::utils::config::load_config::config;
use crate::engine::utils::config::load_env::load_env;
use crate::engine::utils::progress::{ProgressGuard, milestone_crossed};

/// Loads dataset rows into the database.
///
/// All feature/target knowledge comes from enabled plugins through the
/// unified plugin interface: this cycle only orchestrates collection, saving
/// and warm-up handling, with a window size reported by the plugins themselves.
pub struct LoaderCycle {
    pub symbol: String,
    last_candles: Option<DataMap>,
    config: &'static Config,
    print_symbol: String,
    plugin_tx: mpsc::Sender<PluginCommand>,
    pool: PgPool,
    targets: Vec<String>,
    warmup: usize,
    /// Set for automatic training-data loading: persist rows even when
    /// `runtime.with_saves` is disabled, because the whole point is to
    /// populate the dataset before training.
    pub(crate) force_saves: bool,
}

impl CycleGetters for LoaderCycle {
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

impl Cycle for LoaderCycle {}

impl LoaderCycle {
    fn new(
        symbol: String,
        plugin_tx: mpsc::Sender<PluginCommand>,
        pool: PgPool,
        config: &'static Config,
        overview: PluginOverview,
    ) -> Self {
        LoaderCycle {
            print_symbol: format!("{symbol}:"),
            symbol,
            last_candles: None,
            config,
            plugin_tx,
            pool,
            targets: overview.declared_targets,
            warmup: overview.warmup_window,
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

        Ok(Self::new(symbol, plugin_tx, pool, config, overview))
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

    async fn process_slice(
        &self,
        candles: Vec<CandleWithTimestamp>,
    ) -> Result<DataMap, CycleError> {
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

    async fn fetch_candles(
        &self,
        limit: Option<usize>,
    ) -> Result<Vec<CandleWithTimestamp>, CycleError> {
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

    pub async fn run(mut self) -> Result<(), CycleError> {
        if !self.check_symbol().await? {
            return Err(CycleError::SymbolDoesNotExist);
        }

        let mut phase: CyclePhase = CyclePhase::Warmup;

        loop {
            self.wait_for_next_interval().await?;

            let collected = self.collect_latest().await?;
            let (features, targets) = split_declared(collected, &self.targets);

            if self.config.prints.cycle.target {
                if let Some(name) = self.config.resolved_prediction_target()
                    && let Some(target) = targets.get(&name)
                {
                    debug!(
                        "{} Target: {:.5}",
                        self.print_symbol,
                        target,
                    );
                }
            }

            if let CyclePhase::Active = phase {
                // Features lag one candle behind their targets: the row saved
                // now pairs the previous tick's features with fresh targets.
                let last_candles = self.last_candles.clone().unwrap();
                self.save_data(last_candles + targets, &self.pool)
                    .await
                    .map_err(CycleError::AnyhowError)?;
            }

            phase = CyclePhase::Active;
            self.last_candles = Some(features);
        }
    }

    pub async fn run_backtest(mut self) -> Result<(), CycleError> {
        if !self.check_symbol().await? {
            return Err(CycleError::SymbolDoesNotExist);
        }

        info!("{} Backtest has started!", self.print_symbol);

        let all_candles: Vec<CandleWithTimestamp> = self.fetch_candles(Some(1000)).await?;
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

        let total = (all_candles.len() - 1 - self.warmup) as u64;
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
        let progress = ProgressGuard::new(total, self.symbol.clone());
        let mut last_milestone = 0u64;
        let mut processed_rows = 0usize;
        let mut saved_rows = 0usize;

        let mut phase = CyclePhase::Warmup;

        for i in self.warmup..all_candles.len() - 1 {
            let start = i.saturating_sub(self.warmup);
            let window = all_candles[start..i].to_vec();

            let processed = self.process_slice(window).await?;
            let (features, targets) = split_declared(processed, &self.targets);

            if let CyclePhase::Active = phase {
                if let Some(last_candles) = self.last_candles.clone() {
                    self.save_data(last_candles + targets, &self.pool).await?;
                    saved_rows += 1;
                }
            }

            phase = CyclePhase::Active;
            self.last_candles = Some(features);
            processed_rows += 1;
            progress.bar().inc(1);

            if milestone_crossed(progress.position(), total, &mut last_milestone) {
                info!(
                    "{} Progress: {}/{} rows ({}%), saved: {}",
                    self.print_symbol,
                    progress.position(),
                    total,
                    progress.position() * 100 / total,
                    saved_rows
                );
            }
        }

        progress.finish();

        info!(
            "{} Backtest has finished! Processed {} rows, saved {}",
            self.print_symbol, processed_rows, saved_rows
        );

        Ok(())
    }

    // --- Methods ---
    async fn save_data(&self, data: DataMap, pool: &PgPool) -> Result<()> {
        let saves_enabled = self.config.runtime.with_saves || self.force_saves;

        // Persistence disabled: the cycle keeps running, it simply does not
        // write rows anywhere.
        if !saves_enabled {
            return Ok(());
        }

        // Only an EXPLICIT prediction_target gates which rows are worth
        // saving. When the setting is omitted, loading proceeds
        // unconditionally — no model-derived target may sneak a requirement
        // into a pure data-loading run.
        if let Some(target) = self.config.explicit_prediction_target()
            && !data.contains(target)
        {
            return Err(anyhow!(
                "DataMap must contain the prediction target '{target}'!"
            ));
        }

        SQLStandart::insert_row(pool, data).await
    }
}