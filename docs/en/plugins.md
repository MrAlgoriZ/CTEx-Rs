# Dynamic plugin system

The core is a thin orchestrator: it discovers plugins, validates them, registers their database fields and executes them through one unified interface. Plugins are independently compiled dynamic libraries that can be installed, enabled, disabled and extended without touching the core.

---

## Layout

```text
plugins/                     plugin directory (scanned at startup)
  ccxt_plugin/               CCXT_Plugin source (Request Plugin)
    Cargo.toml
    src/lib.rs, client.rs, config.rs
  additional_plugin/         Additional_Plugin source (Processing Plugin)
    Cargo.toml
    src/lib.rs, collection.rs, features/, config.rs
  CCXT_Plugin.yaml           CCXT_Plugin's own settings (no recompile needed)
  Additional_Plugin.yaml     Additional_Plugin's own settings
  *.dll / *.so / *.dylib     compiled libraries (scripts/build_plugins.py)
plugin_api/                  shared ABI crate used by the core and all plugins
config/plugins.yaml          core-side enablement / field selection
```

Build and install the libraries with the cross-platform Python script:

```bash
python scripts/build_plugins.py            # debug
python scripts/build_plugins.py --release  # release
```

It works unchanged on Windows, Linux and macOS, honors `CARGO_TARGET_DIR`, and supports `--target <TRIPLE>` for cross compilation.

## Functional categories

A plugin provides zero or more of:

- **request** — retrieves external data (`fetch_candles`, `check_symbol` operations);
- **processing** — generates, transforms or processes data (`process` operation).

Categories are declared in the manifest and are not mutually exclusive.

The two bundled plugins:

- **CCXT_Plugin** (request): fetches OHLCV candles from ccxt services; provides the `symbol` and `timeframe` fields. The core directly depends on it — if it is missing or disabled, startup terminates with a clear error.
- **Additional_Plugin** (processing): contains all feature/target engineering that previously lived inside the core; declares 64 input features and 16 prediction targets. It explicitly depends on `CCXT_Plugin`.

## Unified ABI

Every plugin exports the same functions (`ctex_plugin_api::ABI_FUNCTIONS`):

| Export | Purpose |
| --- | --- |
| `ctex_abi_version` | ABI version check (currently `1`) |
| `ctex_get_manifest` | standardized metadata: name, version, dependencies, capabilities, provided fields, input window |
| `ctex_init` | initialize with `{config_dir, selected_fields}`; may report an effective `input_window` |
| `ctex_call` | single runtime entry point for standard and plugin-specific operations |
| `ctex_shutdown` | release resources |
| `ctex_free_string` | free strings allocated by the plugin |

All payloads are JSON envelopes (`{ok, data|error}`). Panics inside a plugin never cross the boundary; they are converted into error responses.

Internal implementations may differ completely — the core only ever calls these exports.

## Field declarations and targets

Each plugin declares every field it provides:

```rust
FieldDecl {
    name: "future_return".into(),
    r#type: FieldType::Float,
    target: TargetSpec::Simple(true),   // eligible as a prediction target
}
```

`target` also accepts a model configuration form, mirroring project conventions:

```yaml
target:
  kind: XGBoost
  n_estimators: 100
```

At startup the core ensures the database, the `dataset` table and every column exist: all `DATABASE_URL` needs is a running PostgreSQL server — a missing database, table or column is created automatically. Fields marked as targets are automatically available to Ensemble: reference them as `target_type` in `config/model.yaml` exactly as before. Every target additionally materialises three dataset fields — `*`, `*_pred` and `*_confidence` — which the ensemble fills with the prediction and its rolling confidence. Regular fields flow into the base feature set discovered from the database schema.

The raw core itself contributes only time-based features (`hour_sin`, `hour_cos`, `minute_sin`, `minute_cos`, plus the `timeframe` length in seconds); everything else comes from plugins.

## Core configuration — `config/plugins.yaml`

```yaml
plugins_dir: plugins       # directory scanned for libraries
min_train_rows: 500        # completeness threshold used before training

plugins: {}                # optional per-plugin overrides
# plugins:
#   CCXT_Plugin:
#     enabled: true        # false disables the plugin (and anything depending on it)
#     fields: []           # empty = consume all provided fields
#   Additional_Plugin:
#     enabled: true
#     fields: [return_1, future_return]   # restrict processed fields
```

Keys are manifest names reported by the libraries themselves, so adding a new plugin requires no change here or in the core. Plugins not mentioned stay enabled.

`config/model.yaml` remains the primary reference for model and target configuration; plugin integration extends it rather than replacing it.

## Plugin-private configuration

Each plugin reads its own YAML file (`plugins/CCXT_Plugin.yaml`, `plugins/Additional_Plugin.yaml`, or the normalized `ccxt-plugin.yaml` / `additional-plugin.yaml` forms). The core never parses these files — discovery relies exclusively on exported manifests. Settings such as servers, candle limits, window sizes and target-shaping thresholds change without recompilation.

## Dependencies

Dependencies are declared in the manifest (`depends_on`) and validated recursively before execution: a missing or disabled dependency aborts startup. Initialization order is topological, so a plugin always runs after everything it depends on — including plugins the core never calls directly.

## Automatic training data loading

Before training starts, the manager verifies that every target configured in `model.yaml` holds at least `min_train_rows` non-null values:

1. If anything is missing or insufficient, the appropriate loader runs a bounded backfill over the configured symbols — `LoaderCycle` for single models, `LoaderWMCycle` for ensembles.
2. Rows already present are untouched; only genuinely missing data triggers loading.
3. Completeness is re-verified afterwards. Training never starts on incomplete data; failures are reported with the exact deficient columns.