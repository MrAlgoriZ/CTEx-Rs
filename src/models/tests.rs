#[tokio::test]
async fn test_training() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    let pool =
        sqlx::PgPool::connect(&crate::engine::utils::config::load_env::load_env().database_url)
            .await
            .map_err(|e| return anyhow::anyhow!(format!("{}", e)))?;
    let params = crate::engine::utils::config::load_config::load_config()
        .unwrap()
        .model
        .params
        .clone();

    // Model discovery (base features, layer standards) is fully driven by the
    // configuration and the database schema, so this test needs no knowledge of
    // concrete fields or layer counts.
    let mut model = crate::models::model::create_model(params, None, pool, &[]).await?;
    model.train().await?;

    Ok(())
}

#[tokio::test]
async fn find_best_model_config() -> anyhow::Result<()> {
    use crate::data::requests::database::standart::SQLStandart;
    use crate::models::model::{Model, ModelDependencies};
    use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
    use std::time::Duration;

    dotenvy::dotenv().ok();

    let pool =
        sqlx::PgPool::connect(&crate::engine::utils::config::load_env::load_env().database_url)
            .await
            .map_err(|e| return anyhow::anyhow!(format!("{}", e)))?;

    let targets = [
        "future_volatility".to_string(),
        "future_volume_return".to_string(),
        "future_trend_strength".to_string(),
        "future_range".to_string(),
        "future_return_mean".to_string(),
        "future_return_std".to_string(),
        "future_return_skewness".to_string(),
        "future_return_kurtosis".to_string(),
        "risk_score".to_string(),
        "drawdown_probability".to_string(),
        "tail_event_probability".to_string(),
        "volatility_spike_probability".to_string(),
        "liquidity_drop_probability".to_string(),
        "future_return".to_string(),
        "action_type".to_string(),
        "position_size".to_string(),
    ];

    // Base features are discovered from the schema, so the search keeps
    // working when dataset fields are added or removed.
    let dataset_columns = SQLStandart::dataset_columns(&pool).await?;
    let base_columns = dataset_columns
        .into_iter()
        .filter(|column| column != "id" && column != "symbol")
        .filter(|column| !targets.contains(column))
        .filter(|column| !crate::data::requests::database::standart::is_derived_field(column))
        .collect::<Vec<_>>();

    let total_runs: u64 = ((targets.len() - 1) as u64 * (10 + 1250 + 2 + 10 + 50 + 20 + 1250))
        + (1250 + 50 + 20 + 1250);

    let mp = MultiProgress::new();

    let overall_style = ProgressStyle::with_template(
        "{spinner:.cyan} [{elapsed_precise}] [{bar:50.cyan/blue}] {pos}/{len} runs  ETA {eta}",
    )
    .unwrap()
    .progress_chars("> ");

    let target_style =
        ProgressStyle::with_template("  {spinner:.green} {prefix:.bold}: {msg}").unwrap();

    let overall_pb = mp.add(ProgressBar::new(total_runs));
    overall_pb.set_style(overall_style);
    overall_pb.enable_steady_tick(Duration::from_millis(100));

    let target_pb = mp.add(ProgressBar::new_spinner());
    target_pb.set_style(target_style);
    target_pb.enable_steady_tick(Duration::from_millis(120));

    let mut all_configs: Vec<(
        String,
        std::collections::HashMap<String, f64>,
        crate::engine::utils::config::config_types::ModelConfig,
    )> = Vec::new();

    for target in targets.iter() {
        let target_name = target.clone();
        let standart = SQLStandart::new(base_columns.clone(), [target.clone()]);
        target_pb.set_prefix(target_name.clone());

        // XGBoost
        {
            let n_estimators_arr = [10, 25, 50, 100, 150];
            let max_depth_arr = [1, 2];

            for n_estimators in n_estimators_arr.into_iter() {
                for max_depth in max_depth_arr.into_iter() {
                    match target.as_str() {
                        "action_type" => (),
                        _ => {
                            target_pb.set_message(format!(
                                "XGBoost n_estimators={n_estimators} max_depth={max_depth}"
                            ));

                            let mut xgboost = crate::models::xgboost::XGBoost::new(
                                None,
                                crate::models::TaskType::Regression,
                                target.clone(),
                                standart.clone(),
                                pool.clone(),
                                n_estimators,
                                max_depth,
                            );
                            all_configs.push((
                                target.clone(),
                                xgboost.train().await?.unwrap(),
                                xgboost.get_config().model.clone(),
                            ));
                            overall_pb.inc(1);
                        }
                    };
                }
            }
        }

        // RandomForest
        {
            let n_trees_arr = [10, 25, 50, 75, 100];
            let max_depth_arr = [1, 2];
            let min_samples_leaf_arr = [1, 2, 5, 8, 10];
            let min_samples_split_arr = [2, 5, 10, 15, 20];
            let m_arr = [1, 2, 3, 4, 5];

            for n_trees in n_trees_arr.into_iter() {
                for max_depth in max_depth_arr.into_iter() {
                    for min_samples_leaf in min_samples_leaf_arr.into_iter() {
                        for min_samples_split in min_samples_split_arr.into_iter() {
                            for m in m_arr.into_iter() {
                                target_pb.set_message(format!("RandomForest n_trees={n_trees} depth={max_depth} leaf={min_samples_leaf} split={min_samples_split} m={m}"));

                                match target.as_str() {
                                    "action_type" => {
                                        let mut rf = crate::models::randomforest::RandomForest::new(
                                            None,
                                            crate::models::TaskType::Classification,
                                            target.clone(),
                                            standart.clone(),
                                            pool.clone(),
                                            n_trees,
                                            max_depth,
                                            min_samples_leaf,
                                            min_samples_split,
                                            m,
                                        );
                                        all_configs.push((
                                            target.clone(),
                                            rf.train().await?.unwrap(),
                                            rf.get_config().model.clone(),
                                        ));
                                    }
                                    _ => {
                                        let mut rf = crate::models::randomforest::RandomForest::new(
                                            None,
                                            crate::models::TaskType::Regression,
                                            target.clone(),
                                            standart.clone(),
                                            pool.clone(),
                                            n_trees,
                                            max_depth,
                                            min_samples_leaf,
                                            min_samples_split,
                                            m,
                                        );
                                        all_configs.push((
                                            target.clone(),
                                            rf.train().await?.unwrap(),
                                            rf.get_config().model.clone(),
                                        ));
                                    }
                                };
                                overall_pb.inc(1);
                            }
                        }
                    }
                }
            }
        }

        // Linear
        {
            let solver_arr = [String::from("SVD"), String::from("QR")];

            for solver in solver_arr.into_iter() {
                target_pb.set_message(format!("Linear solver={solver}"));
                match target.as_str() {
                    "action_type" => (),
                    _ => {
                        let mut lr = crate::models::linear::Linear::new(
                            None,
                            crate::models::TaskType::Regression,
                            target.clone(),
                            standart.clone(),
                            pool.clone(),
                            solver.clone(),
                        );
                        all_configs.push((
                            target.clone(),
                            lr.train().await?.unwrap(),
                            lr.get_config().model.clone(),
                        ));
                        overall_pb.inc(1);
                    }
                };
            }
        }

        // Ridge
        {
            let alpha_arr = [0.1, 0.5, 1.0, 5.0, 10.0];
            let solver_arr = ["SVD".to_string(), "Cholesky".to_string()];

            for alpha in alpha_arr.into_iter() {
                for solver in solver_arr.clone().into_iter() {
                    match target.as_str() {
                        "action_type" => (),
                        _ => {
                            target_pb.set_message(format!("Ridge alpha={alpha} solver={solver}"));
                            let mut ridge = crate::models::ridge::Ridge::new(
                                None,
                                crate::models::TaskType::Regression,
                                target.clone(),
                                standart.clone(),
                                pool.clone(),
                                solver.clone(),
                                alpha.clone(),
                            );
                            all_configs.push((
                                target.clone(),
                                ridge.train().await?.unwrap(),
                                ridge.get_config().model.clone(),
                            ));
                            overall_pb.inc(1);
                        }
                    };
                }
            }
        }

        // DecisionTree
        {
            let max_depth_arr = [1, 2];
            let min_samples_leaf_arr = [1, 2, 5, 8, 10];
            let min_samples_split_arr = [2, 5, 10, 15, 20];

            for max_depth in max_depth_arr.into_iter() {
                for min_samples_leaf in min_samples_leaf_arr.into_iter() {
                    for min_samples_split in min_samples_split_arr.into_iter() {
                        target_pb.set_message(format!(
                            "DecisionTree depth={max_depth} leaf={min_samples_leaf} split={min_samples_split}"
                        ));

                        match target.as_str() {
                            "action_type" => {
                                let mut dt = crate::models::decisiontree::DecisionTree::new(
                                    None,
                                    crate::models::TaskType::Classification,
                                    target.clone(),
                                    standart.clone(),
                                    pool.clone(),
                                    max_depth,
                                    min_samples_leaf,
                                    min_samples_split,
                                );
                                all_configs.push((
                                    target.clone(),
                                    dt.train().await?.unwrap(),
                                    dt.get_config().model.clone(),
                                ));
                            }
                            _ => {
                                let mut dt = crate::models::decisiontree::DecisionTree::new(
                                    None,
                                    crate::models::TaskType::Regression,
                                    target.clone(),
                                    standart.clone(),
                                    pool.clone(),
                                    max_depth,
                                    min_samples_leaf,
                                    min_samples_split,
                                );
                                all_configs.push((
                                    target.clone(),
                                    dt.train().await?.unwrap(),
                                    dt.get_config().model.clone(),
                                ));
                            }
                        }

                        overall_pb.inc(1);
                    }
                }
            }
        }

        // KNN
        {
            let algorithm_arr = [String::from("CoverTree"), String::from("LinearSearch")];
            let weight_arr = [String::from("Uniform"), String::from("Distance")];
            let k_arr = [3, 5, 7, 10, 15];

            for algorithm in algorithm_arr.iter() {
                for weight in weight_arr.iter() {
                    for k in k_arr.into_iter() {
                        target_pb.set_message(format!(
                            "KNN algorithm={algorithm} weight={weight} k={k}"
                        ));
                        match target.as_str() {
                            "action_type" => {
                                let mut knn = crate::models::knn::KNN::new(
                                    None,
                                    crate::models::TaskType::Classification,
                                    target.clone(),
                                    standart.clone(),
                                    pool.clone(),
                                    algorithm.clone(),
                                    weight.clone(),
                                    k,
                                );
                                all_configs.push((
                                    target.clone(),
                                    knn.train().await?.unwrap(),
                                    knn.get_config().model.clone(),
                                ));
                            }
                            _ => {
                                let mut knn = crate::models::knn::KNN::new(
                                    None,
                                    crate::models::TaskType::Regression,
                                    target.clone(),
                                    standart.clone(),
                                    pool.clone(),
                                    algorithm.clone(),
                                    weight.clone(),
                                    k,
                                );
                                all_configs.push((
                                    target.clone(),
                                    knn.train().await?.unwrap(),
                                    knn.get_config().model.clone(),
                                ));
                            }
                        }
                        overall_pb.inc(1)
                    }
                }
            }
        }

        // ExtraTrees
        {
            let n_trees_arr = [10, 25, 50, 75, 100];
            let max_depth_arr = [1, 2];
            let min_samples_leaf_arr = [1, 2, 5, 8, 10];
            let min_samples_split_arr = [2, 5, 10, 15, 20];
            let m_arr = [1, 2, 3, 4, 5];

            for n_trees in n_trees_arr.into_iter() {
                for max_depth in max_depth_arr.into_iter() {
                    for min_samples_leaf in min_samples_leaf_arr.into_iter() {
                        for min_samples_split in min_samples_split_arr.into_iter() {
                            for m in m_arr.into_iter() {
                                match target.as_str() {
                                    "action_type" => {}
                                    _ => {
                                        target_pb.set_message(format!(
                                            "ExtraTrees n_trees={n_trees} depth={max_depth} leaf={min_samples_leaf} split={min_samples_split} m={m}"
                                        ));

                                        let mut extra_trees =
                                            crate::models::randomforest::RandomForest::new(
                                                None,
                                                crate::models::TaskType::Regression,
                                                target.clone(),
                                                standart.clone(),
                                                pool.clone(),
                                                n_trees,
                                                max_depth,
                                                min_samples_leaf,
                                                min_samples_split,
                                                m,
                                            );
                                        all_configs.push((
                                            target.clone(),
                                            extra_trees.train().await?.unwrap(),
                                            extra_trees.get_config().model.clone(),
                                        ));

                                        overall_pb.inc(1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        overall_pb.set_message(format!("✓ {target_name} done"));
    }

    overall_pb.finish_with_message("✓ All models trained!");
    target_pb.finish_and_clear();

    let metrics = ["mae", "mse", "rmse", "r2", "thr"];
    let higher_is_better: std::collections::HashMap<&str, bool> =
        std::collections::HashMap::from([
            ("mae", false),
            ("mse", false),
            ("rmse", false),
            ("r2", true),
            ("thr", true),
        ]);

    let mut best_by_metric: std::collections::HashMap<
        &str,
        std::collections::HashMap<
            String,
            (
                String,
                std::collections::HashMap<String, f64>,
                crate::engine::utils::config::config_types::ModelConfig,
            ),
        >,
    > = std::collections::HashMap::new();

    for metric in metrics.iter() {
        best_by_metric.insert(metric, std::collections::HashMap::new());
    }

    for entry in all_configs.iter() {
        let (target_type, metrics_map, config) = entry;
        let target_key = target_type.clone();

        for metric in metrics.iter() {
            let is_higher_better = *higher_is_better.get(metric).unwrap_or(&false);
            let current_value = match metrics_map.get(*metric) {
                Some(v) => *v,
                None => continue,
            };

            let per_target = best_by_metric.get_mut(metric).unwrap();

            let should_replace = match per_target.get(&target_key) {
                None => true,
                Some((_, best_metrics, _)) => {
                    let best_value = *best_metrics.get(*metric).unwrap_or(&f64::NAN);
                    if is_higher_better {
                        current_value > best_value
                    } else {
                        current_value < best_value
                    }
                }
            };

            if should_replace {
                per_target.insert(
                    target_key.clone(),
                    (target_type.clone(), metrics_map.clone(), config.clone()),
                );
            }
        }
    }

    for metric in metrics.iter() {
        println!("Best configs by metric: {}", metric);

        if let Some(per_target) = best_by_metric.get(metric) {
            let mut sorted_targets: Vec<_> = per_target.values().collect();
            sorted_targets.sort_by(|a, b| a.0.clone().cmp(&b.0.clone()));

            for (target_type, metrics_map, model_config) in sorted_targets.iter() {
                let metric_value = metrics_map.get(*metric).copied().unwrap_or(f64::NAN);
                println!(
                    "Target: {:?} | {}: {:.6} | Config: {:#?}",
                    target_type, metric, metric_value, model_config
                );
            }
        }
    }

    Ok(())
}
