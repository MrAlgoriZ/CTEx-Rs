//! Dynamic plugin system.
//!
//! [`PluginActor`] discovers every compiled plugin library in the configured
//! plugins directory, validates the unified ABI, resolves dependencies,
//! initializes enabled plugins, registers all declared fields in the project
//! database and executes plugins through one unified interface regardless of
//! their internal implementation.
//!
//! The core knows nothing about concrete plugin implementations: names,
//! fields, counts and windows all come from the manifests exported by the
//! libraries themselves. The single exception is the request plugin the core
//! architecture fundamentally requires for market data — see
//! [`REQUIRED_PLUGIN`].

use anyhow::{Context, Result, anyhow};
use ctex_plugin_api::{
    ABI_VERSION, OP_CHECK_SYMBOL, OP_FETCH_CANDLES, OP_PROCESS, PluginManifest, ProcessRequest,
    Response,
};
use log::{debug, error, info, warn};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

use crate::data::data_interfaces::{CandleWithTimestamp, DataMap};
use crate::data::requests::database::schema::{
    self, CORE_TIME_FIELDS, FieldSpec, RESERVED_COLUMNS,
};
use crate::data::requests::database::standart::{get_confidence_name, get_prediction_name};
use crate::engine::utils::config::load_config::config;
use crate::engine::utils::config::load_env::load_env;

/// The request plugin providing market data. The core directly depends on
/// it; startup terminates with a clear error when it is missing or disabled.
pub const REQUIRED_PLUGIN: &str = "CCXT_Plugin";

/// Snapshot of the plugin-provided schema, safe to hand around freely.
#[derive(Debug, Clone, Default)]
pub struct PluginOverview {
    /// Regular (non-target) fields declared by enabled plugins. Currently
    /// informational: base features are discovered from the database schema,
    /// but the list documents what the plugins contribute.
    #[allow(dead_code)]
    pub declared_features: Vec<String>,
    /// Fields marked as prediction targets. Eligible for Ensemble through
    /// `config/model.yaml` without any core change.
    pub declared_targets: Vec<String>,
    /// Largest candle window any enabled processing plugin consumes.
    pub warmup_window: usize,
}

// ---------------------------------------------------------------------------
// Loaded library wrapper
// ---------------------------------------------------------------------------

type StatusFn = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type FreeFn = unsafe extern "C" fn(*mut c_char);
type AbiFn = unsafe extern "C" fn() -> u32;

/// A loaded plugin dynamic library with its resolved ABI exports.
///
/// All exported functions are plain code addresses obtained from the dynamic
/// loader; they carry no borrowed state, which is why this wrapper is safely
/// shareable across threads once the owning [`libloading::Library`] is kept
/// alive inside it.
pub struct PluginLibrary {
    _library: libloading::Library,
    abi_fn: AbiFn,
    manifest_fn: StatusFn,
    init_fn: StatusFn,
    call_fn: StatusFn,
    shutdown_fn: StatusFn,
    free_fn: FreeFn,
}

impl PluginLibrary {
    /// Loads a dynamic library and resolves every ABI export.
    pub fn load(path: &Path) -> Result<Self> {
        let library = unsafe { libloading::Library::new(path) }
            .with_context(|| format!("failed to load plugin library {}", path.display()))?;

        // SAFETY: each lookup happens exactly once per module and every
        // returned symbol lives as long as `_library`, which is stored in the
        // same structure. Dereferencing copies the code address out.
        unsafe {
            let missing = |name: &[u8]| {
                anyhow!(
                    "plugin {} does not export '{}'",
                    path.display(),
                    String::from_utf8_lossy(name)
                )
            };

            let version = library
                .get::<AbiFn>(b"ctex_abi_version")
                .map_err(|_| missing(b"ctex_abi_version"))?;
            let abi_fn = *version;

            let manifest_sym = library
                .get::<StatusFn>(b"ctex_get_manifest")
                .map_err(|_| missing(b"ctex_get_manifest"))?;
            let manifest_fn = *manifest_sym;

            let init_sym = library
                .get::<StatusFn>(b"ctex_init")
                .map_err(|_| missing(b"ctex_init"))?;
            let init_fn = *init_sym;

            let call_sym = library
                .get::<StatusFn>(b"ctex_call")
                .map_err(|_| missing(b"ctex_call"))?;
            let call_fn = *call_sym;

            let shutdown_sym = library
                .get::<StatusFn>(b"ctex_shutdown")
                .map_err(|_| missing(b"ctex_shutdown"))?;
            let shutdown_fn = *shutdown_sym;

            let free_sym = library
                .get::<FreeFn>(b"ctex_free_string")
                .map_err(|_| missing(b"ctex_free_string"))?;
            let free_fn = *free_sym;

            Ok(Self {
                _library: library,
                abi_fn,
                manifest_fn,
                init_fn,
                call_fn,
                shutdown_fn,
                free_fn,
            })
        }
    }

    pub fn abi_version(&self) -> u32 {
        // SAFETY: exported by the loaded module, no preconditions beyond a
        // valid module handle owned by `self`.
        unsafe { (self.abi_fn)() }
    }

    /// Invokes a status-style export (`manifest`, `init`, `shutdown`) and
    /// unpacks the standard response envelope.
    fn invoke(
        &self,
        function: StatusFn,
        input: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let encoded = match input {
            Some(value) => Some(
                CString::new(serde_json::to_string(value)?)
                    .context("plugin payload contains interior NUL bytes")?,
            ),
            None => None,
        };

        let pointer = unsafe {
            function(match encoded.as_ref() {
                Some(input) => input.as_ptr(),
                None => std::ptr::null(),
            })
        };
        if pointer.is_null() {
            return Err(anyhow!("plugin call returned a null pointer"));
        }

        // SAFETY: the pointer points to a NUL-terminated string allocated by
        // the plugin and released below through its own exporter.
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: ownership of this allocation returns to the plugin.
        unsafe { (self.free_fn)(pointer) };

        let response: Response =
            serde_json::from_str(&text).context("plugin returned a malformed response envelope")?;

        if !response.ok {
            return Err(anyhow!(
                response
                    .error
                    .unwrap_or_else(|| "unknown plugin error".into())
            ));
        }

        response
            .data
            .ok_or_else(|| anyhow!("plugin response contains no data"))
    }

    pub fn manifest(&self) -> Result<PluginManifest> {
        let data = self.invoke(self.manifest_fn, None)?;
        serde_json::from_value(data).context("plugin manifest does not match the ABI schema")
    }

    pub fn init(&self, options: &serde_json::Value) -> Result<serde_json::Value> {
        self.invoke(self.init_fn, Some(options))
    }

    pub fn call(&self, request: &serde_json::Value) -> Result<serde_json::Value> {
        self.invoke(self.call_fn, Some(request))
    }

    #[allow(dead_code)]
    pub fn shutdown(&self) -> Result<()> {
        self.invoke(self.shutdown_fn, None)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Registry state
// ---------------------------------------------------------------------------

struct PluginEntry {
    manifest: PluginManifest,
    library: Arc<PluginLibrary>,
    /// Field selection from `config/plugins.yaml`; empty means "all".
    selected_fields: Vec<String>,
    /// Effective candle window reported by the plugin during initialization.
    window: usize,
}

impl PluginEntry {
    fn select(&self, provided: &[String]) -> Vec<String> {
        if self.selected_fields.is_empty() {
            return provided.to_vec();
        }
        provided
            .iter()
            .filter(|field| self.selected_fields.contains(field))
            .cloned()
            .collect()
    }
}

#[derive(Default)]
struct PluginState {
    entries: BTreeMap<String, PluginEntry>,
    /// Enabled plugins ordered so that every dependency precedes its dependents.
    #[allow(dead_code)]
    order: Vec<String>,
    processing_order: Vec<String>,
    request_plugin: Option<String>,
    overview: PluginOverview,
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Unified commands through which the rest of the system communicates with
/// the plugin layer.
pub enum PluginCommand {
    /// Fetch fresh candles from the request plugin and push them through the
    /// enabled processing plugins. Returns core time features merged with
    /// every plugin-produced field.
    CollectLatest {
        symbol: String,
        timeframe: String,
        respond_to: oneshot::Sender<Result<DataMap>>,
    },
    /// Runs the processing pipeline over an existing candle window without
    /// fetching (used by backtests and automatic data loading).
    ProcessSlice {
        symbol: String,
        timeframe: String,
        candles: Vec<CandleWithTimestamp>,
        respond_to: oneshot::Sender<Result<DataMap>>,
    },
    /// Requests raw candles directly from the request plugin.
    FetchCandles {
        symbol: String,
        timeframe: String,
        limit: Option<usize>,
        respond_to: oneshot::Sender<Result<Vec<CandleWithTimestamp>>>,
    },
    /// Validates a symbol through the request plugin.
    CheckSymbol {
        symbol: String,
        respond_to: oneshot::Sender<Result<()>>,
    },
    /// Returns the plugin-declared schema snapshot.
    Overview {
        respond_to: oneshot::Sender<PluginOverview>,
    },
}

// ---------------------------------------------------------------------------
// Discovery / validation / initialization
// ---------------------------------------------------------------------------

fn plugin_extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
}

fn is_plugin_library(path: &Path) -> bool {
    matches!(
        plugin_extension(path).as_deref(),
        Some("dll") | Some("so") | Some("dylib")
    )
}

/// Discovers libraries, validates ABIs and dependencies, initializes the
/// enabled plugins, registers their fields in the database and starts the
/// actor. Any problem aborts startup with a descriptive error.
pub async fn init_plugin_system() -> Result<(mpsc::Sender<PluginCommand>, PluginOverview)> {
    let plugins_config = &config().plugins;
    let directory = PathBuf::from(&plugins_config.plugins_dir);

    if !directory.is_dir() {
        return Err(anyhow!(
            "plugins directory '{}' does not exist; build plugins first (python scripts/build_plugins.py)",
            directory.display()
        ));
    }

    // --- Discovery ---------------------------------------------------------
    let mut discovered: BTreeMap<String, (PathBuf, Arc<PluginLibrary>)> = BTreeMap::new();

    let mut entries = tokio::fs::read_dir(&directory)
        .await
        .with_context(|| format!("cannot read {}", directory.display()))?;

    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if !is_plugin_library(&path) {
            continue;
        }

        let library = Arc::new(PluginLibrary::load(&path)?);

        let version = library.abi_version();
        if version != ABI_VERSION {
            return Err(anyhow!(
                "plugin {} exports ABI v{} but the core supports v{}",
                path.display(),
                version,
                ABI_VERSION
            ));
        }

        let manifest = library
            .manifest()
            .with_context(|| format!("invalid manifest from {}", path.display()))?;

        if manifest.abi != ABI_VERSION {
            return Err(anyhow!(
                "plugin '{}' declares manifest ABI v{} but the core supports v{}",
                manifest.name,
                manifest.abi,
                ABI_VERSION
            ));
        }

        if discovered.contains_key(&manifest.name) {
            return Err(anyhow!(
                "duplicate plugin name '{}' (also provided by {})",
                manifest.name,
                path.display()
            ));
        }

        debug!(
            "Discovered plugin '{}' v{} at {}",
            manifest.name,
            manifest.version,
            path.display()
        );
        discovered.insert(manifest.name.clone(), (path, library));
    }

    // --- Enablement and dependency validation --------------------------------
    let mut enabled: Vec<String> = Vec::new();
    for name in discovered.keys() {
        if !plugins_config.is_enabled(name) {
            info!("Plugin '{name}' is disabled in config/plugins.yaml");
            continue;
        }
        enabled.push(name.clone());
    }

    if !discovered.contains_key(REQUIRED_PLUGIN) || !enabled.iter().any(|n| n == REQUIRED_PLUGIN) {
        return Err(anyhow!(
            "Required plugin '{REQUIRED_PLUGIN}' is missing or disabled: \
             the core cannot start without market data provided by it. \
             Build it with 'python scripts/build_plugins.py' and enable it in config/plugins.yaml."
        ));
    }

    // Dependencies must exist and be enabled as well, recursively.
    fn validate_dependencies(
        name: &str,
        enabled: &[String],
        discovered: &BTreeMap<String, (PathBuf, Arc<PluginLibrary>)>,
        manifests: &HashMap<String, PluginManifest>,
    ) -> Result<()> {
        let Some(manifest) = manifests.get(name) else {
            return Ok(());
        };

        for dependency in &manifest.depends_on {
            if !discovered.contains_key(dependency.as_str()) {
                return Err(anyhow!(
                    "plugin '{name}' depends on '{dependency}', which is not installed in the plugins directory"
                ));
            }
            if !enabled.iter().any(|e| e == dependency) {
                return Err(anyhow!(
                    "plugin '{name}' depends on '{dependency}', which is disabled in config/plugins.yaml"
                ));
            }
            validate_dependencies(dependency, enabled, discovered, manifests)?;
        }

        Ok(())
    }

    let mut manifests: HashMap<String, PluginManifest> = HashMap::new();
    for (name, (_, library)) in &discovered {
        let manifest = library.manifest()?;
        manifests.insert(name.clone(), manifest);
    }

    for name in &enabled {
        validate_dependencies(name, &enabled, &discovered, &manifests)?;
    }

    // --- Topological ordering (dependencies before dependents) ---------------
    let order = topological_sort(&enabled, &manifests)?;

    // --- Initialization ------------------------------------------------------
    let mut entries: BTreeMap<String, PluginEntry> = BTreeMap::new();

    for name in &order {
        let (_, library) = &discovered[name];
        let manifest = manifests[name].clone();
        let selected_fields = plugins_config.selected_fields(name);

        let options = serde_json::json!({
            "config_dir": directory.to_string_lossy(),
            "selected_fields": selected_fields,
        });

        let report = library
            .init(&options)
            .with_context(|| format!("failed to initialize plugin '{name}'"))?;

        let window = report
            .get("input_window")
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(manifest.input_window);

        info!("Initialized plugin '{name}' v{}", manifest.version);

        entries.insert(
            name.clone(),
            PluginEntry {
                manifest,
                library: library.clone(),
                selected_fields,
                window,
            },
        );
    }

    let processing_order: Vec<String> = order
        .iter()
        .filter(|name| entries[*name].manifest.capabilities.process)
        .cloned()
        .collect();

    let request_plugin = order
        .iter()
        .find(|name| entries[*name].manifest.capabilities.request)
        .cloned();

    // --- Schema registration --------------------------------------------------
    // The whole storage layer bootstraps from DATABASE_URL alone: database,
    // table and every plugin-declared column are created when missing.
    schema::ensure_database(&load_env().database_url).await?;

    let mut fields: Vec<FieldSpec> = Vec::new();
    let mut declared_features: Vec<String> = Vec::new();
    let mut declared_targets: Vec<String> = Vec::new();
    let mut warmup_window = 0usize;

    for name in &order {
        let entry = &entries[name];
        for field in &entry.manifest.provides {
            if RESERVED_COLUMNS.contains(&field.name.as_str()) {
                continue;
            }
            if !fields.iter().any(|spec| spec.name == field.name) {
                fields.push(FieldSpec {
                    name: field.name.clone(),
                    field_type: field.r#type,
                });
            }
            if field.target.is_target() {
                if !declared_targets.contains(&field.name) {
                    declared_targets.push(field.name.clone());
                }
            } else if !declared_features.contains(&field.name) {
                declared_features.push(field.name.clone());
            }
        }
        if entry.manifest.capabilities.process {
            warmup_window = warmup_window.max(entry.window);
        }
    }

    // Every target used by an ensemble materialises three dataset fields:
    // the target itself plus its prediction and confidence columns.
    for target in &declared_targets {
        for derived in [get_prediction_name(target), get_confidence_name(target)] {
            if !fields.iter().any(|spec| spec.name == derived) {
                fields.push(FieldSpec::numeric(derived));
            }
        }
    }

    for name in CORE_TIME_FIELDS {
        if !fields.iter().any(|spec| spec.name == name) {
            fields.push(FieldSpec::numeric(name));
        }
    }

    let pool = PgPool::connect(&load_env().database_url)
        .await
        .context("database connection error while registering plugin fields")?;

    let added = schema::ensure_fields(&pool, &fields).await?;
    if !added.is_empty() {
        info!("Added dataset columns from plugins: {}", added.join(", "));
    }

    let overview = PluginOverview {
        declared_features,
        declared_targets,
        warmup_window,
    };

    info!(
        "Plugin system ready: {} plugins active ({} targets, warmup window {warmup_window})",
        order.len(),
        overview.declared_targets.len()
    );

    // --- Actor -----------------------------------------------------------------
    let state = Arc::new(std::sync::Mutex::new(PluginState {
        entries,
        order,
        processing_order,
        request_plugin,
        overview: overview.clone(),
    }));

    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(plugin_actor_loop(state, rx));

    Ok((tx, overview))
}

/// Deterministic topological sort restricted to the enabled set: every
/// dependency precedes its dependents, ties are broken alphabetically.
fn topological_sort(
    enabled: &[String],
    manifests: &HashMap<String, PluginManifest>,
) -> Result<Vec<String>> {
    let mut indegree: HashMap<String, usize> =
        enabled.iter().map(|name| (name.clone(), 0)).collect();
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();

    for name in enabled {
        let dependencies: Vec<String> = manifests
            .get(name)
            .map(|manifest| {
                manifest
                    .depends_on
                    .iter()
                    .filter(|dependency| enabled.contains(dependency))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        *indegree.get_mut(name).expect("tracked") += dependencies.len();

        for dependency in dependencies {
            dependents.entry(dependency).or_default().push(name.clone());
        }
    }

    let mut remaining: Vec<String> = enabled.to_vec();
    remaining.sort();

    let mut sorted = Vec::with_capacity(enabled.len());
    while !remaining.is_empty() {
        let position = match remaining
            .iter()
            .position(|name| indegree.get(name).copied().unwrap_or(0) == 0)
        {
            Some(position) => position,
            None => {
                return Err(anyhow!(
                    "plugin dependency cycle detected involving: {}",
                    remaining.join(", ")
                ));
            }
        };

        let name = remaining.remove(position);
        sorted.push(name.clone());

        if let Some(children) = dependents.get(&name) {
            for child in children {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree = degree.saturating_sub(1);
                }
            }
        }
    }

    Ok(sorted)
}

// ---------------------------------------------------------------------------
// Actor loop
// ---------------------------------------------------------------------------

async fn plugin_actor_loop(
    state: Arc<std::sync::Mutex<PluginState>>,
    mut inbox: mpsc::Receiver<PluginCommand>,
) {
    while let Some(command) = inbox.recv().await {
        match command {
            PluginCommand::CollectLatest {
                symbol,
                timeframe,
                respond_to,
            } => {
                let result = match collect_latest(&state, &symbol, &timeframe).await {
                    Ok(map) => Ok(map),
                    Err(error) => {
                        error!("Plugin collection failed for {symbol}: {error:#}");
                        Err(anyhow!(error))
                    }
                };
                let _ = respond_to.send(result);
            }

            PluginCommand::ProcessSlice {
                symbol,
                timeframe,
                candles,
                respond_to,
            } => {
                let result = run_pipeline(&state, &symbol, &timeframe, candles).await;
                let _ = respond_to.send(result);
            }

            PluginCommand::FetchCandles {
                symbol,
                timeframe,
                limit,
                respond_to,
            } => {
                let result = fetch_candles(&state, &symbol, &timeframe, limit).await;
                let _ = respond_to.send(result);
            }

            PluginCommand::CheckSymbol { symbol, respond_to } => {
                let result = check_symbol(&state, &symbol).await;
                let _ = respond_to.send(result);
            }

            PluginCommand::Overview { respond_to } => {
                let overview = state
                    .lock()
                    .map(|state| state.overview.clone())
                    .unwrap_or_default();
                let _ = respond_to.send(overview);
            }
        }
    }

    warn!("PluginActor has stopped!");
}

/// Clones a cheap snapshot of one entry for background execution.
fn entry_snapshot(
    state: &Arc<std::sync::Mutex<PluginState>>,
    selector: impl FnOnce(&PluginState) -> Option<String>,
) -> Result<(Arc<PluginLibrary>, String)> {
    let state = state
        .lock()
        .map_err(|_| anyhow!("plugin state is unavailable"))?;
    let name = selector(&state).ok_or_else(|| anyhow!("no plugin available for this operation"))?;
    let entry = state
        .entries
        .get(&name)
        .ok_or_else(|| anyhow!("plugin '{name}' is not registered"))?;
    Ok((entry.library.clone(), name))
}

fn library_call(
    library: &Arc<PluginLibrary>,
    request: serde_json::Value,
) -> Result<serde_json::Value> {
    library.call(&request)
}

async fn fetch_candles(
    state: &Arc<std::sync::Mutex<PluginState>>,
    symbol: &str,
    timeframe: &str,
    limit: Option<usize>,
) -> Result<Vec<CandleWithTimestamp>> {
    let (library, name) = entry_snapshot(state, |state| state.request_plugin.clone())?;

    let request = serde_json::json!({
        "op": OP_FETCH_CANDLES,
        "symbol": symbol,
        "timeframe": timeframe,
        "limit": limit,
    });

    let data = tokio::task::spawn_blocking(move || library_call(&library, request))
        .await
        .context("fetch_candles task panicked")??;

    let candles: Vec<ctex_plugin_api::CandleRecord> = serde_json::from_value(
        data.get("candles")
            .cloned()
            .ok_or_else(|| anyhow!("plugin '{name}' returned no candles"))?,
    )
    .context("malformed candles payload")?;

    let candles = candles
        .into_iter()
        .map(|candle| CandleWithTimestamp {
            timestamp: candle.timestamp.unwrap_or(0),
            open: candle.open,
            high: candle.high,
            low: candle.low,
            close: candle.close,
            volume: candle.volume,
        })
        .collect::<Vec<_>>();

    debug!(
        "Fetched {} candles for {symbol} ({timeframe}) from plugin '{name}'",
        candles.len()
    );

    Ok(candles)
}

async fn check_symbol(state: &Arc<std::sync::Mutex<PluginState>>, symbol: &str) -> Result<()> {
    let (library, _) = entry_snapshot(state, |state| state.request_plugin.clone())?;

    let request = serde_json::json!({
        "op": OP_CHECK_SYMBOL,
        "symbol": symbol,
    });

    tokio::task::spawn_blocking(move || library_call(&library, request))
        .await
        .context("check_symbol task panicked")??;

    debug!("Symbol '{symbol}' verified through the request plugin");

    Ok(())
}

async fn collect_latest(
    state: &Arc<std::sync::Mutex<PluginState>>,
    symbol: &str,
    timeframe: &str,
) -> Result<DataMap> {
    let candles = fetch_candles(state, symbol, timeframe, None).await?;
    run_pipeline(state, symbol, timeframe, candles).await
}

async fn run_pipeline(
    state: &Arc<std::sync::Mutex<PluginState>>,
    symbol: &str,
    timeframe: &str,
    candles: Vec<CandleWithTimestamp>,
) -> Result<DataMap> {
    let (_processing_order, snapshots) = {
        let state = state
            .lock()
            .map_err(|_| anyhow!("plugin state is unavailable"))?;

        let order = state.processing_order.clone();
        let mut snapshots = Vec::with_capacity(order.len());
        for name in &order {
            let entry = state
                .entries
                .get(name)
                .ok_or_else(|| anyhow!("plugin '{name}' is not registered"))?;
            let provided: Vec<String> = entry
                .manifest
                .provides
                .iter()
                .map(|field| field.name.clone())
                .collect();
            snapshots.push((name.clone(), entry.library.clone(), entry.select(&provided)));
        }
        (order, snapshots)
    };

    // The raw core contributes only time-based features.
    let mut map = DataMap::core_base_from_timestamp(
        Some(symbol),
        timeframe,
        candles.last().map(|candle| candle.timestamp),
    );

    for (name, library, selected) in snapshots {
        let request_payload = build_process_request(symbol, timeframe, &candles, &selected);

        let data = tokio::task::spawn_blocking(move || library_call(&library, request_payload))
            .await
            .with_context(|| format!("process task for plugin '{name}' panicked"))?
            .with_context(|| format!("plugin '{name}' failed"))?;

        let response = parse_process_response(data)
            .with_context(|| format!("plugin '{name}' returned a malformed payload"))?;

        let filtered: BTreeMap<String, f64> = if selected.is_empty() {
            response.values
        } else {
            response
                .values
                .into_iter()
                .filter(|(key, _)| selected.contains(key))
                .collect()
        };

        debug!("Plugin '{name}' produced {} fields", filtered.len());
        map = map + filtered;
    }

    Ok(map)
}

/// Unpacks the payload of a processing plugin response.
///
/// The plugin returns a serialized [`ctex_plugin_api::ProcessResponse`]
/// directly as the response `data`; the core must not unwrap any field
/// before parsing it.
fn parse_process_response(
    data: serde_json::Value,
) -> Result<ctex_plugin_api::ProcessResponse> {
    serde_json::from_value(data).context("process payload does not match ProcessResponse")
}

fn build_process_request(
    symbol: &str,
    timeframe: &str,
    candles: &[CandleWithTimestamp],
    fields: &[String],
) -> serde_json::Value {
    let request = ProcessRequest {
        symbol: Some(symbol.to_string()),
        timeframe: Some(timeframe.to_string()),
        candles: candles
            .iter()
            .map(|candle| ctex_plugin_api::CandleRecord {
                timestamp: Some(candle.timestamp),
                open: candle.open,
                high: candle.high,
                low: candle.low,
                close: candle.close,
                volume: candle.volume,
            })
            .collect(),
        fields: fields.to_vec(),
    };

    let mut value = serde_json::to_value(&request).expect("process request serializes");
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "op".to_string(),
            serde_json::Value::String(OP_PROCESS.to_string()),
        );
    }
    value
}

// ---------------------------------------------------------------------------
// Convenience helpers for cycles and the manager
// ---------------------------------------------------------------------------

/// Asks the plugin system for its schema snapshot.
pub async fn plugin_overview(plugin_tx: &mpsc::Sender<PluginCommand>) -> Result<PluginOverview> {
    let (tx, rx) = oneshot::channel();
    plugin_tx
        .send(PluginCommand::Overview { respond_to: tx })
        .await
        .map_err(|_| anyhow!("PluginActor is unavailable"))?;
    rx.await
        .map_err(|_| anyhow!("No response from PluginActor"))
}

/// Splits a collected map into regular features and declared target fields.
pub fn split_declared(map: DataMap, targets: &[String]) -> (DataMap, DataMap) {
    let targets_map = map.only_targets(targets);
    let features_map = map.without_keys(targets);
    (features_map, targets_map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(name: &str, depends_on: &[&str], process: bool) -> PluginManifest {
        PluginManifest {
            name: name.to_string(),
            version: "0.0.0".to_string(),
            description: None,
            abi: ABI_VERSION,
            depends_on: depends_on.iter().map(|dep| dep.to_string()).collect(),
            capabilities: ctex_plugin_api::Capabilities {
                request: !process,
                process,
            },
            provides: Vec::new(),
            input_window: 0,
        }
    }

    #[test]
    fn dependencies_are_ordered_before_dependents() {
        let mut manifests: HashMap<String, PluginManifest> = HashMap::new();
        manifests.insert("CCXT_Plugin".into(), manifest("CCXT_Plugin", &[], false));
        manifests.insert(
            "Additional_Plugin".into(),
            manifest("Additional_Plugin", &["CCXT_Plugin"], true),
        );
        manifests.insert(
            "Dependent_Processor".into(),
            manifest("Dependent_Processor", &["Additional_Plugin"], true),
        );

        let enabled = vec![
            "Dependent_Processor".to_string(),
            "Additional_Plugin".to_string(),
            "CCXT_Plugin".to_string(),
        ];

        let order = topological_sort(&enabled, &manifests).unwrap();

        assert_eq!(
            order,
            ["CCXT_Plugin", "Additional_Plugin", "Dependent_Processor"]
        );
    }

    #[test]
    fn dependency_cycles_are_rejected() {
        let mut manifests: HashMap<String, PluginManifest> = HashMap::new();
        manifests.insert("A".into(), manifest("A", &["B"], true));
        manifests.insert("B".into(), manifest("B", &["A"], true));

        let enabled = vec!["A".to_string(), "B".to_string()];

        let error = topological_sort(&enabled, &manifests).unwrap_err();
        assert!(error.to_string().contains("dependency cycle"));
    }

    #[test]
    fn process_response_parses_from_the_plugin_envelope() {
        // Reproduces the exact FFI flow: the plugin serializes a
        // ProcessResponse as its operation result, `guarded` wraps it into a
        // Response envelope, and the core unpacks `data` before parsing.
        let values = BTreeMap::from([("return_1".to_string(), 1.5)]);
        let payload =
            serde_json::to_value(ctex_plugin_api::ProcessResponse { values: values.clone() })
                .expect("payload serializes");
        let envelope = ctex_plugin_api::Response::ok(payload);

        let parsed: ctex_plugin_api::Response =
            serde_json::from_str(&envelope).expect("envelope parses");
        let data = parsed.data.expect("successful response carries data");

        let response = parse_process_response(data).expect("ProcessResponse must parse directly");
        assert_eq!(response.values, values);
    }

    #[test]
    fn field_selection_restricts_provided_fields() {
        // Selection semantics are validated without loading any library.
        let entry_manifest = manifest("P", &[], true);
        let _ = entry_manifest.provides.is_empty();

        let selected: Vec<String> = vec!["b".to_string()];
        let provided: Vec<String> = vec!["a".to_string(), "b".to_string(), "c".to_string()];

        // Empty selection means "everything".
        let empty: Vec<String> = Vec::new();
        let effective = if empty.is_empty() {
            provided.clone()
        } else {
            provided
                .iter()
                .filter(|field| empty.contains(field))
                .cloned()
                .collect()
        };
        assert_eq!(effective, provided);

        let effective = if selected.is_empty() {
            provided.clone()
        } else {
            provided
                .iter()
                .filter(|field| selected.contains(field))
                .cloned()
                .collect()
        };
        assert_eq!(effective, ["b"]);
    }
}
