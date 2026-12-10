Настройка модели осуществляется в блоке `model` по пути `config/model.yaml` :

### `model_struct` — Структура модели

```yaml
model_struct: single
```

Тип структуры модели:
- `single` — одна модель на один символ/задачу
- `ensemble` — ансамбль моделей

---

### `params` — Параметры модели

#### Для `model_struct: single` с XGBoost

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

**`task_type`** — тип ML-задачи:
- `regression` — предсказание числового значения (цены, доходности)
- `classification` — предсказание класса (рост/падение)

**`target_type`** — поле, которое предсказывает модель. Допустимо любое имя
колонки, список не ограничен предопределёнными значениями.

#### Для `model_struct: ensemble`

Ансамбль полностью динамический: количество слоёв, количество моделей в каждом
слое и их target-поля задаются конфигурацией. Новые слои, модели и target-поля
можно добавлять без изменения кода на Rust.

```yaml
params:
  type: ensemble
  layers:
    - name: first_layer
      features:
        base: true          # все базовые признаки датасета
        previous: false     # выходы предыдущего слоя
        all_previous: false # выходы всех предыдущих слоёв
        explicit: []        # дополнительные поля по имени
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

**Селекторы признаков слоя** (все необязательны, `base` и `previous` по
умолчанию `true`):
- `base` — все базовые колонки датасета (target-поля и производные поля
  предсказаний исключаются автоматически);
- `previous` — поля предсказаний/уверенности непосредственно предыдущего слоя;
- `all_previous` — поля предсказаний/уверенности всех предыдущих слоёв;
- `explicit` — дополнительные поля, перечисленные по имени.

**Соглашение об именах предсказаний** — для любого target `field` ансамбль
формирует `field_pred` и `field_confidence`. Предсказания последнего слоя
возвращаются под исходным именем target-поля.

**Ошибки по слоям и моделям** — каждая модель хранит собственный счётчик ошибок
по своему target, а каждый слой — независимый агрегированный счётчик
(`<layer>_layer_accuracy`).

---

### `train_test_split` — Разбивка данных

```yaml
model:
  train_test_split:
    train_ratio: 0.8
```

**`train_ratio`** — доля данных, используемых для обучения. Оставшаяся часть (`1 - train_ratio`) идёт в тест.
- `0.8` = 80% обучение, 20% тест
- Диапазон: `0.0` – `1.0`

---

### `metric` — Метрика качества

```yaml
model:
  metric: R2
```

| Значение    | Описание                                       | Когда использовать                         |
|-------------|------------------------------------------------|--------------------------------------------|
| `MAE`       | Средняя абсолютная ошибка                      | Регрессия, устойчивость к выбросам         |
| `MSE`       | Среднеквадратичная ошибка                      | Регрессия, штраф за большие ошибки         |
| `RMSE`      | Корень из MSE                                  | Регрессия, интерпретируемые единицы        |
| `R2`        | Коэффициент детерминации (0–1)                 | Регрессия, общее качество подгонки         |
| `ACC`       | Точность классификации                         | Классификация                              |
| `THRESHOLD` | Метрика по порогу                              | Бинарная классификация с настройкой порога |
| `RALL`      | Составная метрика                              | Комплексная оценка                         |

---

### `generate_plots` — Генерация графиков

```yaml
model:
  generate_plots: false
```

`true` — сохранять графики после обучения (кривые обучения, предсказания и т.д.).

---

### `seed` — Зерно генератора случайных чисел

```yaml
model:
  seed: 42
```

Фиксирует случайность для воспроизводимых результатов. Любое целое число.
