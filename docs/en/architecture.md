# CTEx-Rs Architecture

CTEx-Rs is a modular realtime trading system written in Rust, designed to work with exchange data and machine learning. The project is organized into several layers: an external CCXT service, a dynamic plugin layer, a data layer, a cycle engine, a model layer, and an HTTP API.

## Main components

1. `src/main.rs`
   - Application entry point.
   - Loads configuration from the `config/*.yaml` files and environment variables from `.env`.
   - Initializes the plugin system (`PluginActor`) before anything else; any plugin problem aborts startup with a clear error.
   - Initializes `CycleManager` and starts cycles for the configured symbols.
   - If backend is enabled, starts an HTTP API using `axum`.

2. Configuration
   - `config/model.yaml`, `config/backend.yaml`, `config/runtime.yaml`, `config/behaviour.yaml`, `config/exchange.yaml`, `config/prints.yaml` and `config/plugins.yaml` hold all settings.
   - `src/engine/utils/config/config_types.rs` defines the configuration structure:
     - `ModelConfig`
     - `BackendConfig`
     - `RuntimeConfig`
     - `BehaviourConfig`
     - `PrintsConfig`
     - `TimeframesConfig`
     - `PluginsConfig`

3. External CCXT service
   - The `ccxt_service/` folder contains a Python microservice that uses the `ccxt` library.
   - It is accessed exclusively by the CCXT plugin, which performs its own HTTP requests.
   - The service provides OHLCV loading, ticker data, and symbol validation.

## Plugin layer

The core discovers, validates and executes plugins compiled as dynamic libraries located in `plugins/`. See [plugins.md](plugins.md) for the full description.

- `plugin_api/` — shared ABI crate: manifests, field declarations, standard operations, FFI-safe envelopes.
- `plugins/ccxt_plugin/` — **CCXT_Plugin** (Request Plugin): market data from ccxt services; provides `symbol` and `timeframe`. The core directly depends on it.
- `plugins/additional_plugin/` — **Additional_Plugin** (Processing Plugin): all feature/target engineering; declares 64 features and 16 prediction targets; depends on CCXT_Plugin.
- `src/engine/actors/plugin.rs` — `PluginActor`: discovery, ABI validation, dependency resolution, initialization, database field registration and unified execution.

## Data layer

The data layer now has one direction plus the plugin pipeline:

- `src/data/requests/database/` — database access
  - Implements SQL-standard queries for loading historical data.
  - `schema.rs` manages the dynamic dataset schema: table creation, per-field column registration and training-data completeness checks.

- `src/data/requests/time.rs` — time-based features
  - The raw core collects only `hour_sin`, `hour_cos`, `minute_sin`, `minute_cos` (plus the timeframe length); everything else is produced by plugins.

All feature engineering that previously lived in `src/data/process/` moved into `Additional_Plugin`; raw exchange requests moved into `CCXT_Plugin`.

## Engine and cycles

The engine lives in `src/engine/`.

### CycleManager

- `src/engine/cycles/manager.rs` manages task lifecycle and orchestrates cycles.
- It creates actors and channels for:
  - `SupervisorCommand`
  - `CounterCommand`
  - `ModelCommand`
  - `PredictionsCommand`
  - `ChainCommand`
  - `PluginCommand`
- It launches independent worker tasks for each symbol.
- It restarts cycles on errors and ensures proper state cleanup.
- Before training it verifies dataset completeness and automatically runs the matching loader (loader or loaderwm) for whatever data is missing.

### Cycle types

`src/engine/utils/config/config_types.rs` defines `CycleType`:
- `Loader` — data loading without a model, suitable for single-model workflows.
- `Loaderwm` — data loading with model-aware processing, suitable for ensemble models.
- `Training` — model training mode.

Each cycle type is implemented in its own module:
- `src/engine/cycles/loader/cycle.rs`
- `src/engine/cycles/loaderwm/cycle.rs`
- `src/engine/cycles/training/cycle.rs`

All cycles obtain candles, features and targets exclusively through the `PluginActor` commands (`CollectLatest`, `ProcessSlice`, `FetchCandles`, `CheckSymbol`).

### Runtime modes

`RuntimeConfig` supports two modes:
- `Realtime` — live data execution.
- `Backtest` — historical replay.

All cycles can run in either mode and switch based on configuration.

## Model layer

The `src/models/` folder contains model implementations and the shared `Model` interface.

- `src/models/model.rs` defines a common contract for all models:
  - data loading (`load_data`)
  - train/validation split (`prepare_data`)
  - quality evaluation (`evaluate`)
  - prediction and training logic
- Supported models:
  - `decisiontree.rs`
  - `randomforest.rs`
  - `extratrees.rs`
  - `knn.rs`
  - `linear.rs`
  - `ridge.rs`
  - `xgboost.rs`
  - `ensemble.rs`

`ModelStructure` can be:
- `Single` — a single model
- `Ensemble` — an ensemble scheme

Base features are discovered from the database schema at runtime, so fields declared by any enabled plugin become usable inputs — and targets declared by plugins become eligible for Ensemble through `config/model.yaml` — without any core changes.

Supported metrics include: MAE, MSE, RMSE, R2, Accuracy, and Threshold.

## HTTP API

The API server is implemented in `src/backend/`.

- `src/backend/app.rs` builds `axum` routes.
- `src/backend/commands.rs` contains request handlers.
- `src/backend/structure.rs` defines route structure and API state.

Main endpoints:

- `/` — root endpoint
- `/health` — health check
- `/cycles` — active cycles list
- `/cycles/add` — start a new cycle
- `/cycles/stop` — stop a cycle
- `/cycles/stop_all` — stop all cycles
- `/accuracy` — prediction accuracy
- `/predictions` — prediction list
- `/generate_plots` — generate plots

The API uses channels to send commands to `CycleManager` and receive statistics.

## Data and control flow

1. The application starts and reads configuration.
2. `PluginActor` discovers, validates, initializes and registers plugins; missing required plugins or broken dependencies abort startup.
3. `CycleManager` is initialized.
4. A worker is created for each configured symbol.
5. Each worker selects a `CycleType` and starts the corresponding cycle.
6. The cycle requests candles and processed fields through the plugin interface.
7. The data is stored in the database / fed to the model.
8. Results are stored in application state, counters, and API output.
9. If a cycle fails, the manager restarts it after a pause.

## External integrations

- `ccxt_service/` — Python microservice for exchange requests. It must run separately and be reachable at the addresses configured in `plugins/CCXT_Plugin.yaml`.
- PostgreSQL is connected via `DATABASE_URL`.
- The API server listens on the address from `backend.listener`.

## Architectural highlights

- Asynchronous runtime based on `tokio`.
- Actor model using `tokio::sync::mpsc` and `oneshot` channels.
- Dynamic plugin architecture: independently compiled, configured, installed, enabled/disabled plugins with manifest-driven metadata and database registration.
- Clear separation of responsibility:
  - plugin-provided data and features,
  - cycle management,
  - model training and prediction,
  - API and state handling.
- Support for multiple symbols and multiple cycle types concurrently.
- Flexible configuration of modes, models, and logging output.

## Key modules

- `src/main.rs` — application startup and optional API launch.
- `src/engine/actors/plugin.rs` — plugin discovery, validation, registration and execution.
- `src/engine/cycles/manager.rs` — cycle orchestration and automatic training-data loading.
- `src/data/requests/database/schema.rs` — dynamic dataset schema management.
- `src/engine/utils/config/config_types.rs` — configuration model.
- `src/models/model.rs` — shared machine learning interface.
- `src/backend/app.rs` — HTTP API setup.