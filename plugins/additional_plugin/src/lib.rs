//! Additional_Plugin — processing plugin containing all feature and target
//! engineering that previously lived inside the core.
//!
//! It depends on CCXT_Plugin for raw market data, declares every field it
//! provides (with types and target flags) through its manifest, and reads its
//! settings from its own YAML file so tuning never requires recompilation.

mod collection;
mod config;
mod features;

use std::collections::BTreeMap;
use std::os::raw::c_char;
use std::sync::{Mutex, OnceLock};

use ctex_plugin_api as api;
use ctex_plugin_api::{FieldDecl, FieldType, PluginManifest, TargetSpec};
use serde::Deserialize;
use serde_json::{json, Value};

use config::AdditionalConfig;
use features::Candle;

pub const PLUGIN_NAME: &str = "Additional_Plugin";
pub const PLUGIN_VERSION: &str = "1.0.0";

/// Options the core passes to `ctex_init`.
#[derive(Debug, Default, Deserialize)]
struct InitOptions {
    /// Directory scanned for this plugin's own configuration file.
    #[serde(default)]
    config_dir: Option<String>,
}

static STATE: OnceLock<Mutex<Option<AdditionalConfig>>> = OnceLock::new();

fn state() -> &'static Mutex<Option<AdditionalConfig>> {
    STATE.get_or_init(|| Mutex::new(None))
}

fn lock_state() -> std::sync::MutexGuard<'static, Option<AdditionalConfig>> {
    state().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn manifest() -> PluginManifest {
    let mut provides = collection::FEATURE_FIELDS
        .iter()
        .map(|name| FieldDecl {
            name: (*name).to_string(),
            r#type: FieldType::Float,
            target: TargetSpec::Simple(false),
        })
        .collect::<Vec<_>>();

    provides.extend(collection::TARGET_FIELDS.iter().map(|name| FieldDecl {
        name: (*name).to_string(),
        r#type: FieldType::Float,
        // Targets declared here are automatically eligible for Ensemble via
        // `config/model.yaml` targets; no core changes are needed to use them.
        target: TargetSpec::Simple(true),
    }));

    PluginManifest {
        name: PLUGIN_NAME.to_string(),
        version: PLUGIN_VERSION.to_string(),
        description: Some(
            "Feature and target engineering over raw OHLCV data".to_string(),
        ),
        abi: api::ABI_VERSION,
        depends_on: vec!["CCXT_Plugin".to_string()],
        capabilities: api::Capabilities {
            request: false,
            process: true,
        },
        provides,
        input_window: AdditionalConfig::default().ohlcv_len,
    }
}

fn load_config(options: &InitOptions) -> Result<AdditionalConfig, String> {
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
        None => Ok(AdditionalConfig::default()),
    }
}

fn with_config<R>(operation: impl FnOnce(&AdditionalConfig) -> Result<R, String>) -> Result<R, String> {
    let guard = lock_state();
    let config = guard.as_ref().ok_or("plugin is not initialized")?;
    operation(config)
}

fn process(request: api::ProcessRequest) -> Result<Value, String> {
    let response = with_config(|config| {
        let need = config.ohlcv_len.max(1);
        if request.candles.len() < need {
            return Err(format!(
                "insufficient candles: {} provided, {} required",
                request.candles.len(),
                need
            ));
        }

        let window = &request.candles[request.candles.len() - need..];
        let candles: Vec<Candle> = window
            .iter()
            .map(|record| Candle {
                open: record.open,
                high: record.high,
                low: record.low,
                close: record.close,
                volume: record.volume,
            })
            .collect();

        let mut values: BTreeMap<String, f64> = collection::collect_features(&candles);
        values.extend(collection::collect_targets(&candles, config));

        Ok(values)
    })?;

    let selected: BTreeMap<String, f64> = if request.fields.is_empty() {
        response
    } else {
        response
            .into_iter()
            .filter(|(name, _)| request.fields.contains(name))
            .collect()
    };

    Ok(json!(api::ProcessResponse { values: selected }))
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

/// Initializes the plugin with its own configuration file. The reported
/// `input_window` reflects the configured candle requirement.
#[unsafe(no_mangle)]
pub extern "C" fn ctex_init(options: *const c_char) -> *mut c_char {
    api::guarded(|| {
        let options: InitOptions = if options.is_null() {
            InitOptions::default()
        } else {
            serde_json::from_str(&api::read_request(options)?).map_err(|e| e.to_string())?
        };

        let config = load_config(&options)?;
        let input_window = config.ohlcv_len;
        *lock_state() = Some(config);

        Ok(json!({ "initialized": true, "input_window": input_window }))
    })
}

/// Unified runtime entry point. This plugin implements the standard
/// `process` operation.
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
            api::OP_PROCESS => {
                let request: api::ProcessRequest =
                    serde_json::from_value(value).map_err(|e| e.to_string())?;
                process(request)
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