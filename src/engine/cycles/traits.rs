use anyhow::{Result, anyhow};
use chrono::Utc;
use log::info;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::sleep;

use crate::data::data_interfaces::{DataMap, Timeframe};
use crate::data::requests::database::standart::SQLStandart;
use crate::engine::actors::counter::CounterCommand;
use crate::engine::actors::model::ModelCommand;
use crate::engine::utils::config::config_types::Config;

pub trait CycleGetters {
    fn get_symbol(&self) -> &str;
    fn get_print_symbol(&self) -> &str;
    fn get_config(&self) -> &Config;
}

pub trait CycleGettersForCycleWithModel {
    fn get_pool(&self) -> &sqlx::PgPool;
    fn change_last_predictions(&mut self, predictions: DataMap);
}

pub trait Cycle: CycleGetters {
    async fn wait_for_next_interval(&self) -> Result<()> {
        let timeframe = Timeframe::from_str(&self.get_config().exchange.timeframes.main_timeframe)
            .expect("Invalid timeframe in config!");

        let now = Utc::now();

        match timeframe.seconds() {
            Some(interval) => {
                let now_ts = now.timestamp();
                let next_ts = (((now_ts as f64) / interval) + 1.0) * interval;
                let wait_secs = ((next_ts.round() as i64) - now_ts).max(0) as u64;

                if wait_secs > 0 {
                    sleep(Duration::from_secs(wait_secs)).await;
                }
            }

            None => {
                return Err(anyhow!("invalid timeframe in config"));
            }
        }

        sleep(Duration::from_secs(2)).await;

        if self.get_config().prints.cycle.cycle_start {
            info!("{} Cycle started", self.get_print_symbol());
        }

        Ok(())
    }
}

pub trait CycleWithModel: Cycle + CycleGettersForCycleWithModel {
    async fn predict(
        &mut self,
        data: DataMap,
        model_tx: &mpsc::Sender<ModelCommand>,
    ) -> Result<f64> {
        // Accuracy-tracking cycles always need one concrete target to read
        // from the model output.
        let Some(prediction_target) = self.get_config().resolved_prediction_target() else {
            return Err(anyhow!(
                "Prediction target is not configured and the model declares no targets"
            ));
        };

        if !data.contains(&prediction_target) {
            let (tx, rx) = oneshot::channel();

            model_tx
                .send(ModelCommand::Predict {
                    data,
                    respond_to: tx,
                })
                .await?;

            let pred = rx.await?;

            // debug!("pred: {:#?}", &pred);

            self.change_last_predictions(pred.clone());
            pred.get(&prediction_target)
                .ok_or_else(|| {
                    anyhow!(
                        "Model must predict configured prediction target '{prediction_target}'"
                    )
                })
                .copied()
        } else {
            Err(anyhow!("Data to prediction should not have the target"))
        }
    }

    async fn update_counters(&self, value: f64, counter_tx: &mpsc::Sender<CounterCommand>) {
        let _ = counter_tx
            .send(CounterCommand::Increment {
                symbol: self.get_symbol().to_uppercase(),
                value,
            })
            .await;
    }

    async fn handle_mistake(
        &self,
        true_data: DataMap,
        predicted_data: DataMap,
        counter_tx: &mpsc::Sender<CounterCommand>,
        model_tx: Option<&mpsc::Sender<ModelCommand>>,
    ) -> Result<()> {
        // The containment guard applies only when a target is actually
        // configured; otherwise any complete row may be submitted.
        if let Some(target) = self.get_config().resolved_prediction_target()
            && !true_data.contains(&target)
        {
            return Err(anyhow!("In submitted data does not contain target!"));
        }

        if self.get_config().runtime.with_saves {
            SQLStandart::insert_row(
                self.get_pool(),
                true_data.clone() + predicted_data.prediction_features(),
            )
            .await?;
        }

        if self.get_config().runtime.with_training
            && let Some(mtx) = model_tx
        {
            let (tx, rx) = oneshot::channel();
            let _ = counter_tx
                .send(CounterCommand::GetShiftedAccuracy {
                    symbol: self.get_symbol().to_string(),
                    window: 3,
                    respond_to: tx,
                })
                .await;

            let rx_result = rx.await;

            if let Ok(shifted_acc) = rx_result
                && shifted_acc.unwrap_or(0.0) == 0.0
            {
                let targets = true_data.only_targets(&self.get_config().model.params.targets());
                let (tx, rx) = oneshot::channel();
                let _ = mtx
                    .send(ModelCommand::HandleMistakes {
                        true_data: targets,
                        predicted_data,
                        respond_to: tx,
                    })
                    .await;
                let _ = rx.await;
            }
        }
        Ok(())
    }

    fn log_prediction(&self, prediction: f64) {
        if self.get_config().prints.cycle.prediction {
            match self.get_config().resolved_prediction_target() {
                Some(target) => info!(
                    "{} Model {target} prediction: {prediction}",
                    self.get_print_symbol()
                ),
                None => info!(
                    "{} Model prediction: {prediction}",
                    self.get_print_symbol()
                ),
            }
        }
    }

    async fn print_accuracy(&self, counter_tx: &mpsc::Sender<CounterCommand>) {
        let (tx_local, rx_local) = oneshot::channel();
        let _ = counter_tx
            .send(CounterCommand::GetAccuracy {
                symbol: self.get_symbol().to_uppercase(),
                respond_to: tx_local,
            })
            .await;

        let (tx_global, rx_global) = oneshot::channel();
        let _ = counter_tx
            .send(CounterCommand::GetTotalAccuracy {
                respond_to: tx_global,
            })
            .await;

        if let (Ok(Some(local_acc)), Ok(global_acc)) = (rx_local.await, rx_global.await) {
            info!(
                "{} L ACC {:.2}% | G ACC {:.2}%",
                self.get_print_symbol(),
                local_acc,
                global_acc
            );
        }
    }
}
