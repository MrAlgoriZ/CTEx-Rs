# CTEx-Rs - Rust implementation of the 'CTEx-Ai' project

![Status](https://img.shields.io/badge/status-completed-brightgreen) ![License](https://img.shields.io/badge/license-GPL-blue) ![Language](https://img.shields.io/badge/language-Rust-orange)

This repository is a Rust implementation of the 'CTEx-Ai' project. CTEx-Ai is a fully modular realtime algorithmic predicting system for exchanges (Binance) using machine learning technologies.

## Run
To run the binary, you must prepare the environment:
  - Start the exchange microservice at https://github.com/MrAlgoriZ/ccxt-python-service (./ccxt_service/start.sh)
  - Create a .env file containing the DATABASE_URL parameter
  - Build the plugin libraries once with `python scripts/build_plugins.py --release` (they are loaded dynamically from `plugins/`)
  - Startup configuration is described in the files at `config/` (see [documentation](docs/en/config.md))

## Startup configuration
Configs are created automatically, but their parameters can be changed. More details in the [documentation](docs/en/config.md). The dynamic plugin system is described in [plugins.md](docs/en/plugins.md).

## Database preparation
The application creates and extends the `dataset` table automatically: every field declared by installed plugins is registered at startup, so no manual column list is required. Historical background on the table layout is in [database.md](docs/en/database.md).
You must pass the database URL in the environment variable named DATABASE_URL.
The format of this URL must be: `postgresql://example.user:example.password@example.ip:example.port/example.database`

## Build instructions
Copy the files (access to the private repository is required)
```bash
git clone https://github.com/MrAlgoriZ/CTEx-Rs.git
```
Create a .env file (details above), the config files are located at `config/`.
Build dependencies: Rust
**Run**
```bash
python scripts/build_plugins.py --release   # build & install plugin libraries
cargo run --release
```
The build script is plain Python and works unchanged on Windows, Linux and macOS.
**Or compile**
```bash
cargo build --release && ./target/release/CTEx-Rs
```

## About the project
The project implements 7 regression models and 3 classification models. It also includes a custom Ensemble model that outputs both regression and classification results.

### Project structure [architecture.md](docs/en/architecture.md):
```
├── Cargo.lock
├── Cargo.toml
├── scripts
│   └── build_plugins.py
├── plugin_api
│   ├── Cargo.toml
│   └── src
│       └── lib.rs
├── plugins
│   ├── CCXT_Plugin.yaml
│   ├── Additional_Plugin.yaml
│   ├── ccxt_plugin
│   │   ├── Cargo.toml
│   │   └── src
│   │       ├── client.rs
│   │       ├── config.rs
│   │       └── lib.rs
│   └── additional_plugin
│       ├── Cargo.toml
│       └── src
│           ├── collection.rs
│           ├── config.rs
│           ├── features
│           │   ├── auxiliary.rs
│           │   ├── basic.rs
│           │   └── mod.rs
│           └── lib.rs
├── ccxt_service
│   ├── backend
│   │   └── backend.py
│   ├── ccxt_requests
│   │   └── requests.py
│   ├── private_key.pem
│   ├── public_key.pem
│   ├── pyproject.toml
│   ├── README.md
│   ├── start.sh
│   ├── utils
│   │   ├── cache.py
│   │   ├── crypto.py
│   │   └── errors.py
│   └── uv.lock
├── CHANGELOG.md
├── config
│   ├── backend.yaml
│   ├── behaviour.yaml
│   ├── exchange.yaml
│   ├── model.yaml
│   ├── plugins.yaml
│   ├── prints.yaml
│   └── runtime.yaml
├── docs
├── LICENSE
├── README.md
└── src
    ├── backend
    │   ├── app.rs
    │   ├── commands.rs
    │   ├── mod.rs
    │   ├── README.md
    │   └── structure.rs
    ├── data
    │   ├── data_interfaces.rs
    │   ├── mod.rs
    │   └── requests
    │       ├── database
    │       │   ├── mod.rs
    │       │   ├── requests.rs
    │       │   ├── schema.rs
    │       │   └── standart.rs
    │       ├── mod.rs
    │       └── time.rs
    ├── engine
    │   ├── actors
    │   │   ├── chain.rs
    │   │   ├── counter.rs
    │   │   ├── mod.rs
    │   │   ├── model.rs
    │   │   ├── plugin.rs
    │   │   └── prediction.rs
    │   ├── cycles
    │   │   ├── loader
    │   │   │   ├── cycle.rs
    │   │   │   └── mod.rs
    │   │   ├── loaderwm
    │   │   │   ├── cycle.rs
    │   │   │   └── mod.rs
    │   │   ├── training
    │   │   │   ├── cycle.rs
    │   │   │   └── mod.rs
    │   │   ├── mod.rs
    │   │   ├── manager.rs
    │   │   └── traits.rs
    │   ├── mod.rs
    │   ├── state
    │   │   ├── chain.rs
    │   │   ├── counters.rs
    │   │   └── mod.rs
    │   └── utils
    │       ├── colors.rs
    │       ├── config
    │       │   ├── config_types.rs
    │       │   ├── load_config.rs
    │       │   ├── load_env.rs
    │       │   └── mod.rs
    │       ├── log.rs
    │       └── mod.rs
    ├── main.rs
    └── models
        ├── decisiontree.rs
        ├── ensemble.rs
        ├── extratrees.rs
        ├── knn.rs
        ├── linear.rs
        ├── metrics.rs
        ├── model.rs
        ├── mod.rs
        ├── randomforest.rs
        ├── ridge.rs
        └── xgboost.rs
```
## Support

- Email: [b.a.d.xdev@proton.me](mailto:b.a.d.xdev@proton.me)
- Telegram: [@QmralgorizQ](https://t.me/QmralgorizQ)
