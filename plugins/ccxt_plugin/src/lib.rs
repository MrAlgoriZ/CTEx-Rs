//! CCXT_Plugin — request plugin providing raw market data from a ccxt
//! service.
//!
//! The plugin is fully self-contained: it performs its own HTTP requests,
//! manages server health and reads its settings from its own YAML file, so
//! behaviour can be adjusted without recompilation.

mod client;
mod config;

use std::os::raw::c_char;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ctex_plugin_api as api;
use ctex_plugin_api::{FieldDecl, FieldType, PluginManifest, TargetSpec};
use serde::Deserialize;
use serde_json::{Value, json};

use client::CcxtClient;
use config::CcxtConfig;

pub const PLUGIN_NAME: &str = "CCXT_Plugin";
pub const PLUGIN_VERSION: &str = "1.0.0";

/// Options the core passes to `ctex_init`.
#[derive(Debug, Default, Deserialize)]
struct InitOptions {
    /// Directory scanned for this plugin's own configuration file.
    #[serde(default)]
    config_dir: Option<String>,
}

struct PluginState {
    client: CcxtClient,
    last_refresh: Instant,
}

static STATE: OnceLock<Mutex<Option<PluginState>>> = OnceLock::new();

fn state() -> &'static Mutex<Option<PluginState>> {
    STATE.get_or_init(|| Mutex::new(None))
}

fn lock_state() -> std::sync::MutexGuard<'static, Option<PluginState>> {
    // A poisoned lock only means a previous call failed; the contained state
    // itself remains valid, so poisoning is intentionally ignored.
    state().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn manifest() -> PluginManifest {
    PluginManifest {
        name: PLUGIN_NAME.to_string(),
        version: PLUGIN_VERSION.to_string(),
        description: Some(
            "Fetches OHLCV candles and ticker information from ccxt services".to_string(),
        ),
        abi: api::ABI_VERSION,
        depends_on: Vec::new(),
        capabilities: api::Capabilities {
            request: true,
            process: false,
        },
        provides: vec![
            FieldDecl {
                name: "symbol".to_string(),
                r#type: FieldType::String,
                target: TargetSpec::Simple(false),
            },
            FieldDecl {
                name: "timeframe".to_string(),
                r#type: FieldType::Float,
                target: TargetSpec::Simple(false),
            },
        ],
        input_window: 0,
    }
}

fn load_config(options: &InitOptions) -> Result<CcxtConfig, String> {
    let path = options.config_dir.as_deref().and_then(|dir| {
        api::find_config_file(std::path::Path::new(dir), PLUGIN_NAME)
    });

    match path {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            serde_yaml::from_str(&text)
                .map_err(|e| format!("invalid YAML in {}: {e}", path.display()))
        }
        None => Ok(CcxtConfig::default()),
    }
}

/// Runs `operation` against the initialized client.
fn with_client<R>(
    operation: impl FnOnce(&mut CcxtClient) -> Result<R, String>,
) -> Result<R, String> {
    // Refresh inactive servers at most once per minute.
    {
        let mut guard = lock_state();
        let state = guard.as_mut().ok_or("plugin is not initialized")?;
        if state.last_refresh.elapsed() > Duration::from_secs(60) {
            state.client.refresh_servers();
            state.last_refresh = Instant::now();
        }
    }

    let mut guard = lock_state();
    let state = guard.as_mut().ok_or("plugin is not initialized")?;
    operation(&mut state.client)
}

// ---------------------------------------------------------------------------
// ABI exports (unified interface)
// ---------------------------------------------------------------------------

/// Returns the ABI version implemented by this plugin.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_abi_version() -> u32 {
    api::ABI_VERSION
}

/// Returns the standardized manifest as a JSON response envelope.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_get_manifest() -> *mut c_char {
    api::guarded(|| serde_json::to_value(manifest()).map_err(|e| e.to_string()))
}

/// Initializes the plugin with its own configuration file.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_init(options: *const c_char) -> *mut c_char {
    api::guarded(|| {
        let options: InitOptions = if options.is_null() {
            InitOptions::default()
        } else {
            serde_json::from_str(&api::read_request(options)?).map_err(|e| e.to_string())?
        };

        let config = load_config(&options)?;
        let client = CcxtClient::new(config);

        *lock_state() = Some(PluginState {
            client,
            last_refresh: Instant::now(),
        });

        Ok(json!({ "initialized": true }))
    })
}

/// Unified runtime entry point. Standard operations are defined in
/// `ctex_plugin_api`; unsupported ones report a clear error.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_call(request: *const c_char) -> *mut c_char {
    api::guarded(|| {
        let text = api::read_request(request)?;
        let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;

        let op = value
            .get("op")
            .and_then(Value::as_str)
            .ok_or("'op' field is missing")?;

        match op {
            api::OP_FETCH_CANDLES => {
                let request: api::FetchCandlesRequest =
                    serde_json::from_value(value).map_err(|e| e.to_string())?;

                let limit = {
                    let config_limit = lock_state()
                        .as_ref()
                        .map(|state| (state.client.default_limit(), state.client.max_limit()));
                    match config_limit {
                        Some((default, max)) => request.limit.unwrap_or(default).min(max.max(1)),
                        None => request.limit.ok_or("limit is required")?,
                    }
                };

                let candles = with_client(|client| {
                    client.fetch_candles(&request.symbol, &request.timeframe, limit)
                })?;

                Ok(json!({ "candles": candles }))
            }

            api::OP_CHECK_SYMBOL => {
                let request: api::CheckSymbolRequest =
                    serde_json::from_value(value).map_err(|e| e.to_string())?;

                with_client(|client| client.check_symbol(&request.symbol))?;

                Ok(json!({ "checked": true }))
            }

            other => Err(format!("unsupported operation '{other}'")),
        }
    })
}

/// Releases plugin resources.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_shutdown() -> *mut c_char {
    api::guarded(|| {
        *lock_state() = None;
        Ok(json!({ "shutdown": true }))
    })
}

/// Frees strings allocated by this plugin's exports.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_free_string(pointer: *mut c_char) {
    api::free_string(pointer)
}