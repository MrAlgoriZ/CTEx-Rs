use anyhow::{Result, anyhow};
use log::{error, info, warn};
use sqlx::PgPool;
use std::collections::HashMap;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Duration, sleep};

use crate::data::requests::database::schema;
use crate::engine::actors::chain::{ChainActor, ChainCommand};
use crate::engine::actors::counter::{CounterActor, CounterCommand};
use crate::engine::actors::model::{ModelActor, ModelCommand};
use crate::engine::actors::plugin::{PluginCommand, PluginOverview, plugin_overview};
use crate::engine::actors::prediction::{PredictionsActor, PredictionsCommand};
use crate::engine::cycles::loader::cycle::LoaderCycle;
use crate::engine::cycles::loaderwm::cycle::LoaderWMCycle;
use crate::engine::cycles::training::cycle::TrainingCycle;
use crate::engine::utils::config::config_types::{Config, CycleType, RuntimeType};
use crate::engine::utils::config::load_config::config;
use crate::engine::utils::config::load_env::load_env;
use crate::models::ModelStructure;
use crate::models::model::create_model;

pub enum CycleError {
    SymbolDoesNotExist,
    AnyhowError(anyhow::Error),
}

impl std::fmt::Debug for CycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CycleError::SymbolDoesNotExist => write!(f, "symbol does not exist"),
            CycleError::AnyhowError(error) => write!(f, "{error:?}"),
        }
    }
}

impl std::fmt::Display for CycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CycleError::SymbolDoesNotExist => write!(f, "symbol does not exist"),
            CycleError::AnyhowError(error) => write!(f, "{error}"),
        }
    }
}

impl From<anyhow::Error> for CycleError {
    fn from(err: anyhow::Error) -> Self {
        CycleError::AnyhowError(err)
    }
}

pub enum SupervisorCommand {
    StartCycle {
        symbol: String,
        cycle_type: CycleType,
        respond_to: oneshot::Sender<Result<()>>,
    },
    StopCycle {
        symbol: String,
        respond_to: oneshot::Sender<Result<()>>,
    },
    StopAll {
        respond_to: oneshot::Sender<()>,
    },
    ListActive {
        respond_to: oneshot::Sender<Vec<String>>,
    },
    SetModel {
        model_tx: mpsc::Sender<ModelCommand>,
    },
    SetChain {
        chain_tx: mpsc::Sender<ChainCommand>,
    },
    ChainHandle {
        respond_to: oneshot::Sender<Option<mpsc::Sender<ChainCommand>>>,
    },
}

struct CycleSupervisor {
    workers: HashMap<String, WorkerHandle>,
    model_tx: Option<mpsc::Sender<ModelCommand>>,
    chain_tx: Option<mpsc::Sender<ChainCommand>>,
    counter_tx: mpsc::Sender<CounterCommand>,
    plugin_tx: mpsc::Sender<PluginCommand>,
    inbox: mpsc::Receiver<SupervisorCommand>,
}

impl CycleSupervisor {
    fn new(
        counter_tx: mpsc::Sender<CounterCommand>,
        plugin_tx: mpsc::Sender<PluginCommand>,
    ) -> (Self, mpsc::Sender<SupervisorCommand>) {
        let (tx, rx) = mpsc::channel(50);

        (
            Self {
                workers: HashMap::new(),
                model_tx: None,
                chain_tx: None,
                counter_tx,
                plugin_tx,
                inbox: rx,
            },
            tx,
        )
    }

    async fn run(mut self) {
        info!("Supervisor has started!");

        while let Some(cmd) = self.inbox.recv().await {
            match cmd {
                SupervisorCommand::StartCycle {
                    symbol,
                    cycle_type,
                    respond_to,
                } => {
                    let result = self.start_worker(symbol, cycle_type).await;
                    let _ = respond_to.send(result);
                }

                SupervisorCommand::StopCycle { symbol, respond_to } => {
                    let result = self.stop_worker(&symbol).await;
                    let _ = respond_to.send(result);
                }

                SupervisorCommand::StopAll { respond_to } => {
                    self.stop_all_workers().await;
                    let _ = respond_to.send(());
                }

                SupervisorCommand::ListActive { respond_to } => {
                    let active: Vec<String> = self.workers.keys().cloned().collect();
                    let _ = respond_to.send(active);
                }

                SupervisorCommand::SetModel { model_tx } => {
                    self.model_tx = Some(model_tx);
                    info!("Model has installed in Supervisor");
                }

                SupervisorCommand::SetChain { chain_tx } => {
                    self.chain_tx = Some(chain_tx);
                    info!("Chain has installed in Supervisor");
                }

                SupervisorCommand::ChainHandle { respond_to } => {
                    let _ = respond_to.send(self.chain_tx.clone());
                }
            }
        }

        warn!("Supervisor has stopped!");
    }

    async fn start_worker(&mut self, symbol: String, cycle_type: CycleType) -> Result<()> {
        if self.workers.contains_key(&symbol) {
            return Err(anyhow!(format!("Worker {} already running!", symbol)));
        }

        if matches!(cycle_type, CycleType::Training) && self.model_tx.is_none() {
            return Err(anyhow!("Model is not initialized for cycle!"));
        }

        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        let model_tx = self.model_tx.clone();
        let counter_tx = self.counter_tx.clone();
        let plugin_tx = self.plugin_tx.clone();
        let chain_tx = self.chain_tx.clone();
        let symbol_clone = symbol.clone();

        let task = tokio::spawn(async move {
            Self::worker_loop(
                symbol_clone,
                cycle_type,
                counter_tx,
                plugin_tx,
                model_tx,
                chain_tx,
                shutdown_rx,
            )
            .await;
        });

        self.workers.insert(
            symbol.clone(),
            WorkerHandle {
                symbol: symbol.clone(),
                task,
                shutdown_tx,
            },
        );

        info!("Worker {} has started ({:?})!", symbol, cycle_type);
        Ok(())
    }

    async fn stop_worker(&mut self, symbol: &str) -> Result<()> {
        match self.workers.remove(symbol) {
            Some(handle) => {
                handle.stop().await;
                Ok(())
            }
            None => Err(anyhow!(format!("Worker {} not found!", symbol))),
        }
    }

    async fn stop_all_workers(&mut self) {
        let workers = std::mem::take(&mut self.workers);
        for (_, handle) in workers {
            handle.stop().await;
        }
    }

    async fn worker_loop(
        symbol: String,
        cycle_type: CycleType,
        counter_tx: mpsc::Sender<CounterCommand>,
        plugin_tx: mpsc::Sender<PluginCommand>,
        model_tx: Option<mpsc::Sender<ModelCommand>>,
        chain_tx: Option<mpsc::Sender<ChainCommand>>,
        mut shutdown_rx: mpsc::Receiver<()>,
    ) {
        loop {
            tokio::select! {
                _ = shutdown_rx.recv() => {
                    warn!("Worker {} received shutdown signal!", symbol);
                    break;
                }

                result = Self::run_cycle_once(&symbol, cycle_type, &counter_tx, &plugin_tx, &model_tx, &chain_tx) => {
                    match result {
                        Ok(_) => {
                            info!("Worker {} has finished normally", symbol);
                            if let Some(ctx) = &chain_tx {
                                let (tx, rx) = oneshot::channel();
                                let _ = ctx
                                    .send(ChainCommand::DeleteChain {
                                        symbol: symbol.clone(),
                                        respond_to: tx,
                                    })
                                    .await;
                                let _ = rx.await;
                            }
                            break;
                        }
                        Err(e) => {
                            match e {
                                CycleError::AnyhowError(err) => {
                                    error!("Worker {} crashed: {:#}, restarting in 5 sec", symbol, err);
                                    if let Some(ctx) = &chain_tx {
                                        let (tx, rx) = oneshot::channel();
                                        let _ = ctx
                                            .send(ChainCommand::DeleteChain {
                                                symbol: symbol.clone(),
                                                respond_to: tx,
                                            })
                                            .await;
                                        let _ = rx.await;
                                    }
                                    sleep(Duration::from_secs(5)).await;
                                }
                                CycleError::SymbolDoesNotExist => {
                                    error!("Token {} does not exist!", symbol);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    async fn run_cycle_once(
        symbol: &str,
        cycle_type: CycleType,
        counter_tx: &mpsc::Sender<CounterCommand>,
        plugin_tx: &mpsc::Sender<PluginCommand>,
        model_tx: &Option<mpsc::Sender<ModelCommand>>,
        chain_tx: &Option<mpsc::Sender<ChainCommand>>,
    ) -> Result<(), CycleError> {
        let config = config();

        match cycle_type {
            CycleType::Loader => {
                if let ModelStructure::Ensemble = config.model.model_struct {
                    warn!(
                        "LoaderCycle not for Ensemble model type. Use LoaderWMCycle instead!"
                    );
                }
                let cycle = LoaderCycle::init(symbol.to_string(), plugin_tx.clone())
                    .await
                    .map_err(CycleError::from)?;
                sleep(Duration::from_secs(10)).await;

                match config.runtime.runtime_type {
                    RuntimeType::Realtime => cycle.run().await?,
                    RuntimeType::Backtest => cycle.run_backtest().await?,
                }
            }
            CycleType::Loaderwm => {
                if let ModelStructure::Single = config.model.model_struct {
                    warn!(
                        "LoaderWMCycle not for Single model type. Use LoaderCycle instead!"
                    );
                }
                let cycle = LoaderWMCycle::init(symbol.to_string(), plugin_tx.clone())
                    .await
                    .map_err(CycleError::from)?;
                sleep(Duration::from_secs(10)).await;

                match config.runtime.runtime_type {
                    RuntimeType::Realtime => {
                        cycle
                            .run(counter_tx, model_tx.as_ref(), chain_tx.as_ref())
                            .await?
                    }
                    RuntimeType::Backtest => {
                        cycle
                            .run_backtest(model_tx.as_ref(), chain_tx.as_ref())
                            .await?
                    }
                }
            }
            CycleType::Training => {
                let cycle = TrainingCycle::init(symbol.to_string(), plugin_tx.clone())
                    .await
                    .map_err(CycleError::from)?;
                sleep(Duration::from_secs(10)).await;

                let model = model_tx.as_ref().ok_or_else(|| {
                    CycleError::AnyhowError(anyhow!("Model not initialized for Training cycle!"))
                })?;
                match config.runtime.runtime_type {
                    RuntimeType::Realtime => {
                        cycle.run(counter_tx, model, chain_tx.as_ref()).await?
                    }
                    RuntimeType::Backtest => cycle.run_backtest(model, chain_tx.as_ref()).await?,
                }
            }
        }
        Ok(())
    }
}

struct WorkerHandle {
    symbol: String,
    task: tokio::task::JoinHandle<()>,
    shutdown_tx: mpsc::Sender<()>,
}

impl WorkerHandle {
    async fn stop(self) {
        let _ = self.shutdown_tx.send(()).await;
        let _ = self.task.await;
        warn!("Worker {} has stopped!", self.symbol);
    }
}

pub struct CycleManager {
    config: &'static Config,
    supervisor_tx: mpsc::Sender<SupervisorCommand>,
    counter_tx: mpsc::Sender<CounterCommand>,
    prediction_tx: mpsc::Sender<PredictionsCommand>,
    plugin_tx: mpsc::Sender<PluginCommand>,
    plugin_overview: PluginOverview,
    _counter_task: tokio::task::JoinHandle<()>,
    _supervisor_task: tokio::task::JoinHandle<()>,
    _prediction_task: tokio::task::JoinHandle<()>,
}

impl CycleManager {
    pub async fn new(plugin_tx: mpsc::Sender<PluginCommand>) -> Self {
        let config = config();
        let counter_capacity = config.behaviour.accuracy_capacity;
        let prediction_capacity = config.behaviour.predictions_capacity;

        let plugin_overview = plugin_overview(&plugin_tx)
            .await
            .expect("PluginActor must be initialized before the manager");

        let (counter_actor, counter_tx) = CounterActor::new(counter_capacity);
        let counter_task = tokio::spawn(counter_actor.run());

        let (prediction_actor, prediction_tx) = PredictionsActor::new(prediction_capacity);
        let prediction_task = tokio::spawn(prediction_actor.run());

        let (supervisor, supervisor_tx) =
            CycleSupervisor::new(counter_tx.clone(), plugin_tx.clone());
        let supervisor_task = tokio::spawn(supervisor.run());

        Self {
            config,
            supervisor_tx,
            counter_tx,
            prediction_tx,
            plugin_tx,
            plugin_overview,
            _counter_task: counter_task,
            _supervisor_task: supervisor_task,
            _prediction_task: prediction_task,
        }
    }

    pub async fn run_all(
        &mut self,
        symbols: Vec<String>,
        cycle_types: HashMap<String, CycleType>,
    ) -> Result<()> {
        let needs_model = symbols.iter().any(|symbol| {
            matches!(
                cycle_types.get(symbol).unwrap_or(&CycleType::Loader),
                CycleType::Training | CycleType::Loaderwm
            ) && self.config.runtime.with_model
        });

        if needs_model {
            self.initialize_model().await.map_err(|e| anyhow!(e))?;
        }

        if needs_model && self.config.model.generate_plots {
            self.initialize_chain().await.map_err(|e| anyhow!(e))?;
        }

        for symbol in &symbols {
            let cycle_type = cycle_types.get(symbol).unwrap_or(&CycleType::Loader);
            self.add_cycle(symbol.clone(), *cycle_type).await?;
        }

        info!("Started {} cycles: {}", symbols.len(), symbols.join(", "));

        Ok(())
    }

    /// Verifies that the database holds everything the configured model needs
    /// and loads whatever is missing before training starts.
    ///
    /// The appropriate loader (loader or loaderwm, depending on the model
    /// structure) runs a bounded backfill over the configured symbols; rows
    /// already present are left untouched because only genuinely missing data
    /// triggers the load. Training never starts with an incomplete dataset.
    async fn ensure_training_data(&self) -> Result<(), String> {
        let min_rows = self.config.plugins.min_train_rows;
        let required: Vec<String> = {
            let mut required = self.config.model.params.targets();
            // The tracked prediction target joins the requirement list only
            // when one is actually configured or derivable.
            if let Some(target) = self.config.resolved_prediction_target() {
                required.push(target);
            }
            required.sort();
            required.dedup();
            required
        };

        let pool = PgPool::connect(&load_env().database_url)
            .await
            .map_err(|e| format!("Database connection error: {e}"))?;

        let report = schema::check_completeness(&pool, &required, min_rows)
            .await
            .map_err(|e| format!("Data completeness check failed: {e}"))?;

        if report.is_complete() {
            info!("Training data verified: all required fields hold at least {min_rows} rows");
            return Ok(());
        }

        info!(
            "Training data incomplete ({}); starting automatic data loading",
            report.summary()
        );

        // Choose the loader matching the model structure: single models use
        // the plain loader, ensemble models the loader-with-model variant.
        let symbols = self.config.exchange.symbols.clone();

        for symbol in &symbols {
            let result = match self.config.model.model_struct {
                ModelStructure::Single => {
                    let mut cycle = LoaderCycle::init(symbol.clone(), self.plugin_tx.clone())
                        .await
                        .map_err(|e| format!("LoaderCycle init failed for {symbol}: {e}"))?;
                    cycle.force_saves = true;
                    cycle.run_backtest().await
                }
                ModelStructure::Ensemble => {
                    let mut cycle = LoaderWMCycle::init(symbol.clone(), self.plugin_tx.clone())
                        .await
                        .map_err(|e| format!("LoaderWMCycle init failed for {symbol}: {e}"))?;
                    cycle.force_saves = true;
                    // No live model exists yet during initial loading, so
                    // intermediate predictions are synthesized.
                    cycle.run_backtest(None, None).await
                }
            };

            match result {
                Ok(()) => info!("Data loading finished for {symbol}"),
                Err(error) => {
                    return Err(format!(
                        "Automatic data loading failed for {symbol}: {error:?}. \
                         Training aborted to avoid running on incomplete data."
                    ));
                }
            }
        }

        let report = schema::check_completeness(&pool, &required, min_rows)
            .await
            .map_err(|e| format!("Data completeness re-check failed: {e}"))?;

        if !report.is_complete() {
            return Err(format!(
                "Training data is still insufficient after loading: {}. \
                 Training aborted.",
                report.summary()
            ));
        }

        info!("Training data successfully loaded and verified");
        Ok(())
    }

    async fn initialize_model(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.supervisor_tx
            .send(SupervisorCommand::StopAll { respond_to: tx })
            .await
            .map_err(|_| "Supervisor is unavailable!".to_string())?;
        let _ = rx.await;

        // Training may only start once every required field/target holds
        // enough data; missing pieces are loaded automatically.
        self.ensure_training_data().await?;

        let pool = PgPool::connect(&load_env().database_url)
            .await
            .map_err(|e| format!("Database connection error: {}", e))?;

        let params = config().model.params.clone();

        // Plugin-declared targets never enter the base feature set, exactly
        // like the targets configured in model.yaml itself.
        let excluded_targets: Vec<String> = self
            .plugin_overview
            .declared_targets
            .iter()
            .cloned()
            .chain(params.targets().into_iter())
            .collect();

        let mut model = create_model(params, Some(self.prediction_tx.clone()), pool, &excluded_targets)
            .await
            .map_err(|e| format!("Model initialization error: {}", e))?;

        model
            .train()
            .await
            .map_err(|e| format!("Model training error: {}", e))?;

        let (model_actor, model_tx) = ModelActor::new(model);
        tokio::spawn(model_actor.run());

        self.supervisor_tx
            .send(SupervisorCommand::SetModel { model_tx })
            .await
            .map_err(|_| "Failed to update model in Supervisor!".to_string())?;

        Ok(())
    }

    async fn initialize_chain(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.supervisor_tx
            .send(SupervisorCommand::StopAll { respond_to: tx })
            .await
            .map_err(|_| "Supervisor is unavailable!".to_string())?;
        let _ = rx.await;

        let (chain_actor, chain_tx) = ChainActor::new();
        tokio::spawn(chain_actor.run());

        self.supervisor_tx
            .send(SupervisorCommand::SetChain { chain_tx })
            .await
            .map_err(|_| "Failed to update chain in Supervisor!".to_string())?;

        Ok(())
    }

    pub async fn add_cycle(&self, symbol: String, cycle_type: CycleType) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.supervisor_tx
            .send(SupervisorCommand::StartCycle {
                symbol,
                cycle_type,
                respond_to: tx,
            })
            .await
            .map_err(|_| anyhow!("Supervisor is unavailable!"))?;

        rx.await
            .map_err(|_| anyhow!("No response from Supervisor!"))?
    }

    // Handles need only for REST API. If tx isn't need for API, don't do handle for this
    pub fn counter_handle(&self) -> mpsc::Sender<CounterCommand> {
        self.counter_tx.clone()
    }

    pub fn supervisor_handle(&self) -> mpsc::Sender<SupervisorCommand> {
        self.supervisor_tx.clone()
    }

    pub fn prediction_handle(&self) -> mpsc::Sender<PredictionsCommand> {
        self.prediction_tx.clone()
    }
}