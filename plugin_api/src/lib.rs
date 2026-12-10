//! Shared ABI definitions for CTEx-Rs plugins.
//!
//! Every plugin is a native dynamic library (`*.dll`, `*.so` or `*.dylib`)
//! compiled independently from the core. The core loads such libraries at
//! startup and communicates with them exclusively through a small, fixed set
//! of C-ABI functions:
//!
//! * [`ABI_FUNCTIONS`] — lifecycle exports every plugin must implement;
//! * [`ctex_call`] — the single unified runtime entry point, driven by JSON
//!   payloads whose shape is described below.
//!
//! All runtime data crosses the boundary as JSON strings. Plugins allocate
//! returned strings with the same allocator they were built with and the core
//! releases them via the plugin's own `ctex_free_string` export.
//!
//! # Lifecycle exports
//!
//! ```text
//! ctex_abi_version() -> u32
//! ctex_get_manifest() -> *mut c_char          // PluginManifest as JSON
//! ctex_init(*const c_char) -> *mut c_char     // init options as JSON -> status envelope
//! ctex_call(*const c_char) -> *mut c_char     // operation JSON -> response envelope
//! ctex_shutdown() -> *mut c_char              // status envelope
//! ctex_free_string(*mut c_char)
//! ```
//!
//! # Standard operations
//!
//! Request plugins fetch external data, processing plugins transform or
//! generate data. Both are invoked through `ctex_call` with one of the
//! standard operations declared in this module:
//!
//! * [`OP_FETCH_CANDLES`] — request plugins return raw OHLCV records;
//! * [`OP_CHECK_SYMBOL`] — request plugins validate a symbol;
//! * [`OP_PROCESS`] — processing plugins turn raw records into field values.
//!
//! Plugins may expose additional operations of their own; the unified
//! interface stays the same for all of them.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};

/// Current ABI version. A core refuses to load a plugin exporting a different
/// version.
pub const ABI_VERSION: u32 = 1;

/// Names of the lifecycle functions every plugin library must export.
pub const ABI_FUNCTIONS: [&str; 6] = [
    "ctex_abi_version",
    "ctex_get_manifest",
    "ctex_init",
    "ctex_call",
    "ctex_shutdown",
    "ctex_free_string",
];

// ---------------------------------------------------------------------------
// Manifest and field declarations
// ---------------------------------------------------------------------------

/// The numeric type of a declared database field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    #[default]
    Float,
    Int,
    /// Text field (stored as `TEXT`; reserved names like `symbol` are managed
    /// by the core itself and never re-registered).
    String,
}

/// How a provided field participates in prediction targets.
///
/// `false` marks a regular input feature. `true` marks a prediction target.
/// An object form carries additional model configuration, mirroring the
/// structure used in project configuration files:
///
/// ```yaml
/// target: false
/// # or
/// target:
///   kind: XGBoost
///   n_estimators: 100
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TargetSpec {
    /// Plain boolean flag.
    Simple(bool),
    /// Target with a recommended model configuration.
    Model(ModelTarget),
}

impl Default for TargetSpec {
    fn default() -> Self {
        TargetSpec::Simple(false)
    }
}

impl TargetSpec {
    pub fn is_target(&self) -> bool {
        match self {
            TargetSpec::Simple(flag) => *flag,
            TargetSpec::Model(_) => true,
        }
    }

    /// The model kind recommended for this target, if any.
    pub fn kind(&self) -> Option<&str> {
        match self {
            TargetSpec::Model(model) => Some(model.kind.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelTarget {
    pub kind: String,
    #[serde(flatten, default)]
    pub model: serde_json::Map<String, serde_json::Value>,
}

/// One field a plugin provides to the system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDecl {
    pub name: String,
    #[serde(default)]
    pub r#type: FieldType,
    #[serde(default)]
    pub target: TargetSpec,
}

/// Functional categories of a plugin. Categories are not mutually exclusive:
/// a plugin may request external data, process data, or both.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub request: bool,
    #[serde(default)]
    pub process: bool,
}

/// Standardized metadata exposed directly by a plugin through
/// `ctex_get_manifest`. The core never reads plugin-specific YAML files to
/// discover this information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_abi")]
    pub abi: u32,
    /// Names of other plugins this plugin depends on.
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub capabilities: Capabilities,
    /// Fields this plugin provides, including types and target flags.
    #[serde(default)]
    pub provides: Vec<FieldDecl>,
    /// Number of raw candle records this plugin consumes per call. The core
    /// uses the maximum over all enabled processing plugins as its warm-up
    /// window instead of hard-coding any length.
    #[serde(default)]
    pub input_window: usize,
}

fn default_abi() -> u32 {
    ABI_VERSION
}

impl PluginManifest {
    pub fn provided_fields(&self) -> Vec<String> {
        self.provides.iter().map(|field| field.name.clone()).collect()
    }

    pub fn target_fields(&self) -> Vec<String> {
        self.provides
            .iter()
            .filter(|field| field.target.is_target())
            .map(|field| field.name.clone())
            .collect()
    }

    pub fn feature_fields(&self) -> Vec<String> {
        self.provides
            .iter()
            .filter(|field| !field.target.is_target())
            .map(|field| field.name.clone())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Standard operations and their payloads
// ---------------------------------------------------------------------------

/// Request operation: fetch raw OHLCV candle records for a symbol/timeframe.
pub const OP_FETCH_CANDLES: &str = "fetch_candles";
/// Request operation: validate that a symbol exists on the exchange.
pub const OP_CHECK_SYMBOL: &str = "check_symbol";
/// Processing operation: turn raw candle records into field values.
pub const OP_PROCESS: &str = "process";

/// Raw market record shared by all request/processing traffic.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CandleRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchCandlesRequest {
    pub symbol: String,
    pub timeframe: String,
    /// `None` lets the plugin apply its configured default.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSymbolRequest {
    pub symbol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessRequest {
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub timeframe: Option<String>,
    /// Raw records ordered oldest first.
    pub candles: Vec<CandleRecord>,
    /// Requested output fields. Empty means "everything I can provide".
    #[serde(default)]
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessResponse {
    pub values: BTreeMap<String, f64>,
}

// ---------------------------------------------------------------------------
// FFI-safe envelopes and helpers
// ---------------------------------------------------------------------------

/// Unified response envelope carried by every `ctex_call` / `ctex_init` /
/// `ctex_shutdown` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(data: impl Serialize) -> String {
        let data = serde_json::to_value(data).unwrap_or(serde_json::Value::Null);
        serde_json::to_string(&Response {
            ok: true,
            error: None,
            data: Some(data),
        })
        .expect("response serialization cannot fail")
    }

    pub fn err(error: impl Into<String>) -> String {
        serde_json::to_string(&Response {
            ok: false,
            error: Some(error.into()),
            data: None,
        })
        .expect("response serialization cannot fail")
    }

    /// Extracts the typed payload of a successful response.
    pub fn into_data<T: DeserializeOwned>(self) -> Result<T, String> {
        if !self.ok {
            return Err(self.error.unwrap_or_else(|| "unknown plugin error".into()));
        }
        match self.data {
            Some(value) => serde_json::from_value(value)
                .map_err(|e| format!("malformed plugin response: {e}")),
            None => Err("plugin response contains no data".into()),
        }
    }
}

/// Reads a NUL-terminated C string owned by the caller.
pub fn read_request(pointer: *const c_char) -> Result<String, String> {
    if pointer.is_null() {
        return Err("null request pointer".into());
    }
    // SAFETY: the contract guarantees a valid NUL-terminated string here.
    unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map(|text| text.to_string())
        .map_err(|e| format!("request is not valid UTF-8: {e}"))
}

/// Releases a string previously allocated by a plugin export.
///
/// Strings are allocated with a hidden length prefix so they can be freed
/// exactly even though only the data pointer crosses the boundary.
pub fn free_string(pointer: *mut c_char) {
    if pointer.is_null() {
        return;
    }
    unsafe {
        let base = (pointer as *mut u8).sub(std::mem::size_of::<usize>());
        let length = (base as *const usize).read();
        let layout = std::alloc::Layout::from_size_align_unchecked(
            std::mem::size_of::<usize>() + length + 1,
            std::mem::align_of::<usize>(),
        );
        std::alloc::dealloc(base, layout);
    }
}

/// Serializes `text` into a length-prefixed heap allocation whose data
/// pointer (NUL-terminated) is handed to the caller.
fn into_c_string(text: String) -> *mut c_char {
    let bytes = text.as_bytes();
    let total = std::mem::size_of::<usize>() + bytes.len() + 1;

    // SAFETY: the layout matches exactly what `free_string` recreates.
    unsafe {
        let base = std::alloc::alloc(std::alloc::Layout::from_size_align_unchecked(
            total,
            std::mem::align_of::<usize>(),
        ));
        if base.is_null() {
            return std::ptr::null_mut();
        }

        (base as *mut usize).write(bytes.len());
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            base.add(std::mem::size_of::<usize>()),
            bytes.len(),
        );
        *base.add(std::mem::size_of::<usize>() + bytes.len()) = 0;

        base.add(std::mem::size_of::<usize>()) as *mut c_char
    }
}

/// Runs `operation` across the FFI boundary without ever unwinding into the
/// host application, converting panics into error responses.
pub fn guarded(operation: impl FnOnce() -> Result<serde_json::Value, String>) -> *mut c_char {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation));
    let body = match result {
        Ok(Ok(value)) => Response::ok(value),
        Ok(Err(message)) => Response::err(message),
        Err(panic) => {
            let message = if let Some(text) = panic.downcast_ref::<&str>() {
                (*text).to_string()
            } else if let Some(text) = panic.downcast_ref::<String>() {
                text.clone()
            } else {
                "unknown panic".to_string()
            };
            Response::err(format!("plugin panicked: {message}"))
        }
    };
    into_c_string(body)
}

// ---------------------------------------------------------------------------
// Plugin configuration conventions
// ---------------------------------------------------------------------------

/// Candidate file names of a plugin's own configuration file inside the
/// plugins directory, in order of preference:
///
/// 1. the manifest name verbatim (`CCXT_Plugin.yaml`);
/// 2. the normalized form (lowercase, non-alphanumeric characters folded
///    into single dashes: `ccxt-plugin.yaml`).
///
/// The core never parses these files; each plugin resolves and reads its own
/// configuration so settings can change without recompilation.
pub fn config_candidates(directory: &Path, name: &str) -> Vec<PathBuf> {
    let normalized = name
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .to_lowercase();

    let mut candidates = vec![directory.join(format!("{name}.yaml"))];

    let normalized_candidate = directory.join(format!("{normalized}.yaml"));
    if normalized_candidate != candidates[0] {
        candidates.push(normalized_candidate);
    }

    candidates
}

/// Returns the first existing configuration candidate, if any.
pub fn find_config_file(directory: &Path, name: &str) -> Option<PathBuf> {
    config_candidates(directory, name)
        .into_iter()
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_roundtrips_through_json() {
        let manifest = PluginManifest {
            name: "Demo".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            abi: ABI_VERSION,
            depends_on: vec!["CCXT_Plugin".to_string()],
            capabilities: Capabilities {
                request: false,
                process: true,
            },
            provides: vec![
                FieldDecl {
                    name: "feature_a".to_string(),
                    r#type: FieldType::Float,
                    target: TargetSpec::Simple(false),
                },
                FieldDecl {
                    name: "alpha".to_string(),
                    r#type: FieldType::Float,
                    target: TargetSpec::Model(ModelTarget {
                        kind: "XGBoost".to_string(),
                        model: serde_json::Map::new(),
                    }),
                },
            ],
            input_window: 48,
        };

        let json = serde_json::to_string(&manifest).unwrap();
        let decoded: PluginManifest = serde_json::from_str(&json).unwrap();

        assert_eq!(decoded.name, "Demo");
        assert_eq!(decoded.feature_fields(), ["feature_a"]);
        assert_eq!(decoded.target_fields(), ["alpha"]);
        assert_eq!(decoded.depends_on, ["CCXT_Plugin"]);
        assert!(decoded.capabilities.process && !decoded.capabilities.request);
    }

    #[test]
    fn target_spec_accepts_bool_and_model_forms() {
        let plain: TargetSpec = serde_yaml::from_str("false").unwrap();
        assert!(!plain.is_target());

        let flagged: TargetSpec = serde_yaml::from_str("true").unwrap();
        assert!(flagged.is_target());

        let model: TargetSpec = serde_yaml::from_str("kind: XGBoost\nn_estimators: 5").unwrap();
        assert!(model.is_target());
        assert_eq!(model.kind(), Some("XGBoost"));
    }

    #[test]
    fn defaults_are_applied_for_minimal_declarations() {
        let field: FieldDecl = serde_yaml::from_str("name: anything").unwrap();
        assert!(!field.target.is_target());
        assert_eq!(field.r#type, FieldType::Float);

        let process: ProcessRequest = serde_yaml::from_str(
            "candles:\n  - open: 1.0\n    high: 2.0\n    low: 0.5\n    close: 1.5\n    volume: 10.0\n",
        )
        .unwrap();
        assert_eq!(process.candles.len(), 1);
        assert!(process.fields.is_empty());
    }

    #[test]
    fn guarded_converts_panics_into_error_envelopes() {
        let pointer = guarded(|| panic!("boom"));
        assert!(!pointer.is_null());
        // SAFETY: guarded returns a heap string freed below.
        let text = unsafe { CStr::from_ptr(pointer) }.to_str().unwrap().to_string();
        free_string(pointer);

        let parsed: Response = serde_json::from_str(&text).unwrap();
        assert!(!parsed.ok);
        assert!(parsed.error.unwrap().contains("boom"));
    }

    #[test]
    fn response_helpers_produce_the_standard_envelope() {
        let ok: Response = serde_json::from_str(&Response::ok(vec![1, 2, 3])).unwrap();
        assert!(ok.ok);

        let err: Response = serde_json::from_str(&Response::err("broken")).unwrap();
        assert!(!err.ok);
        assert_eq!(err.error.as_deref(), Some("broken"));
    }

    #[test]
    fn config_candidates_follow_the_documented_convention() {
        let dir = Path::new("plugins");
        let candidates = config_candidates(dir, "CCXT_Plugin");
        assert_eq!(candidates.len(), 2);
        assert!(candidates[0].ends_with(Path::new("CCXT_Plugin.yaml")));
        assert!(candidates[1].ends_with(Path::new("ccxt-plugin.yaml")));

        // An already-normalized name does not duplicate the candidate.
        let single = config_candidates(dir, "demo");
        assert_eq!(single.len(), 1);
    }
}