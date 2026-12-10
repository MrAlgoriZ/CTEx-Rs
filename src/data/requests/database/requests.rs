use anyhow::{Result, anyhow};
use log::error;
use sqlx::{Column, Error, PgPool, Row, query, query_scalar};
use std::collections::BTreeMap;

use crate::data::data_interfaces::DataMap;
use crate::data::requests::database::standart::SQLStandart;
use crate::engine::utils::colors::Fore;

impl SQLStandart {
    /// Loads every row from the `dataset` table using this standard's dynamic
    /// column list.
    pub async fn select_all(&self, pool: &PgPool) -> Result<Vec<DataMap>, Error> {
        let all_columns = self.columns();

        if all_columns.is_empty() {
            return Err(Error::Configuration(
                "SQLStandart has no columns to select".into(),
            ));
        }

        let rows = sqlx::query(&format!(
            "SELECT symbol, {} FROM dataset",
            all_columns.join(", ")
        ))
        .fetch_all(pool)
        .await?;

        let mut result: Vec<DataMap> = Vec::with_capacity(rows.len());

        for row in rows {
            let symbol: String = row.try_get("symbol")?;

            let mut values = BTreeMap::new();
            for column in row.columns().iter().skip(1) {
                let name = column.name();
                let value: Option<f64> = row.try_get(name)?;
                values.insert(name.to_string(), value.unwrap_or(f64::NAN));
            }

            result.push(DataMap::new(Some(symbol), values));
        }

        Ok(result)
    }

    /// Introspects the `dataset` table and returns its columns in declaration
    /// order.
    ///
    /// This is what allows the architecture to pick up newly added database
    /// fields automatically instead of relying on hard-coded field lists.
    pub async fn dataset_columns(pool: &PgPool) -> Result<Vec<String>, Error> {
        query_scalar::<_, String>(
            "SELECT column_name \
             FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'dataset' \
             ORDER BY ordinal_position",
        )
        .fetch_all(pool)
        .await
    }

    /// Saves a dynamic row. Columns are taken from the `DataMap` itself, so no
    /// fixed schema is required.
    pub async fn insert_row(pool: &PgPool, values: DataMap) -> Result<()> {
        let columns = values.get_keys();
        let columns_str = columns.join(", ");

        let mut placeholder_index: u128 = 1;
        let placeholders = columns
            .iter()
            .map(|_| {
                placeholder_index += 1;
                format!("${}", placeholder_index)
            })
            .collect::<Vec<_>>()
            .join(", ");

        let sql = format!(
            "INSERT INTO dataset (symbol, {}) VALUES ($1, {})",
            columns_str, placeholders
        );

        let mut q = query(&sql).bind(values.symbol.clone());

        for k in columns.iter() {
            q = q.bind(values.get(k).copied().unwrap_or(f64::NAN));
        }

        q.execute(pool).await.map_err(|e| {
            error!("{}Data not saved to database: {:?}", Fore::Red.as_str(), e);
            anyhow!(format!("{e}"))
        })?;

        Ok(())
    }
}
