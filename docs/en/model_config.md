Model settings are configured under the `model` section in `config/model.yaml`.

## `model_struct` — model structure

```yaml
model_struct: single
```

Model structure types:
- `single` — a single model for one symbol/task
- `ensemble` — an ensemble of models

---

## `params` — model parameters

### For `model_struct: single` with XGBoost

```yaml
params:
  type: single
  params:
    kind: XGBoost
    task_type: regression
    target_type: position_size
    n_estimators: 100
    max_depth: 5
```

**`task_type`** — ML task type:
- `regression` — predict a numeric value
- `classification` — predict a class

**`target_type`** — the field the model predicts. Any column name is valid;
it is not restricted to a predefined list.

### For `model_struct: ensemble`

Ensembles are fully dynamic. The number of layers, the number of models in
each layer and their targets are all read from configuration, so new layers,
models and target fields can be added without changing any Rust code.

```yaml
params:
  type: ensemble
  layers:
    - name: first_layer
      features:
        base: true          # every base dataset feature
        previous: false     # outputs of the previous layer
        all_previous: false # outputs of all earlier layers
        explicit: []        # extra fields selected by name
      models:
        - kind: XGBoost
          task_type: regression
          target_type: future_volatility
          n_estimators: 100
          max_depth: 1

    - name: second_layer
      features:
        base: true
        previous: true
      models:
        - kind: XGBoost
          task_type: regression
          target_type: risk_score
          n_estimators: 100
          max_depth: 1

    - name: third_layer
      features:
        base: true
        all_previous: true
      models:
        - kind: XGBoost
          task_type: regression
          target_type: future_return
          n_estimators: 100
          max_depth: 1
        - kind: RandomForest
          task_type: classification
          target_type: action_type
          n_trees: 100
          max_depth: 1
          min_samples_leaf: 1
          min_samples_split: 1
          m: 1
```

**Layer feature selectors** (all optional, `base` and `previous` are `true` by
default):
- `base` — include every base dataset column (targets and derived prediction
  columns are excluded automatically);
- `previous` — include the prediction/confidence fields of the immediately
  preceding layer;
- `all_previous` — include the prediction/confidence fields of every earlier
  layer;
- `explicit` — include additional fields by name.

**Prediction naming convention** — for any target `field`, the ensemble
produces `field_pred` and `field_confidence`. Final-layer predictions are
returned under their raw target name.

**Per-layer and per-model error tracking** — every model keeps its own error
counter keyed by target, and every layer keeps an independent aggregate error
counter (`<layer>_layer_accuracy`).

---

## `train_test_split` — data split

```yaml
model:
  train_test_split:
    train_ratio: 0.8
```

**`train_ratio`** — the fraction of data used for training. The remainder (`1 - train_ratio`) is used for testing.
- `0.8` = 80% training, 20% testing
- Range: `0.0` to `1.0`

---

## `metric` — evaluation metric

```yaml
model:
  metric: R2
```

| Value       | Description                                     | Use case                                  |
|-------------|-------------------------------------------------|-------------------------------------------|
| `MAE`       | mean absolute error                             | regression, outlier robustness            |
| `MSE`       | mean squared error                              | regression, penalizes large errors        |
| `RMSE`      | root mean squared error                         | regression, interpretable units           |
| `R2`        | coefficient of determination                     | regression, overall model fit             |
| `ACC`       | classification accuracy                          | classification                            |
| `THRESHOLD` | threshold-based accuracy                         | binary classification with custom margin  |
| `RALL`      | combined metric                                  | comprehensive assessment                  |

---

## `generate_plots` — plot generation

```yaml
model:
  generate_plots: false
```

`true` — save plots after training.

---

## `seed` — random seed

```yaml
model:
  seed: 42
```

Fixes randomness for reproducible results. Any integer value is valid.
