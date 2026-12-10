//! Dynamic schema management for the `dataset` table.
//!
//! The core owns no fixed column list: every field an enabled plugin declares
//! through its manifest — plus the small set of time-based features the raw
//! core itself produces — is registered here at startup. Fields can be added
//! freely; nothing depends on hardcoded schemas or column counts.

use anyhow::{Context, Result, anyhow};
use ctex_plugin_api::FieldType;
use log::{info, warn};

use crate::data::requests::database::standart::SQLStandart;

/// Columns that exist for structural reasons and are never plugin-managed.
pub const RESERVED_COLUMNS: [&str; 2] = ["id", "symbol"];

/// Time-based fields collected by the raw core itself. Everything else in the
/// dataset is produced by plugins.
pub const CORE_TIME_FIELDS: [&str; 5] = [
    "timeframe",
    "hour_sin",
    "hour_cos",
    "minute_sin",
    "minute_cos",
];

/// A single dynamic field request: name plus storage type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    pub name: String,
    pub field_type: FieldType,
}

impl FieldSpec {
    pub fn numeric(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            field_type: FieldType::Float,
        }
    }
}

/// Validates an identifier before it reaches any DDL statement.
fn validate_identifier(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let first = chars.next();

    let valid = matches!(first, Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');

    if valid {
        Ok(())
    } else {
        Err(anyhow!("invalid database field name '{name}'"))
    }
}

fn column_sql_type(field_type: FieldType) -> &'static str {
    match field_type {
        FieldType::Float | FieldType::Int => "DOUBLE PRECISION",
        FieldType::String => "TEXT",
    }
}

/// Creates the `dataset` table when it does not exist yet.
pub async fn ensure_dataset_table(pool: &sqlx::PgPool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS dataset (
            id SERIAL PRIMARY KEY,
            symbol TEXT NOT NULL
        )",
    )
    .execute(pool)
    .await
    .context("failed to ensure the dataset table exists")?;

    Ok(())
}

/// Ensures every declared field exists as a column, adding whatever is
/// missing. Returns the names of the newly created columns.
pub async fn ensure_fields(pool: &sqlx::PgPool, fields: &[FieldSpec]) -> Result<Vec<String>> {
    ensure_dataset_table(pool).await?;
    let existing = SQLStandart::dataset_columns(pool)
        .await
        .context("failed to introspect dataset columns")?;

    let mut added = Vec::new();

    for field in fields {
        if RESERVED_COLUMNS.contains(&field.name.as_str()) || existing.contains(&field.name) {
            continue;
        }
        validate_identifier(&field.name)?;

        let sql = format!(
            "ALTER TABLE dataset ADD COLUMN IF NOT EXISTS \"{}\" {}",
            field.name,
            column_sql_type(field.field_type)
        );

        sqlx::query(&sql)
            .execute(pool)
            .await
            .with_context(|| format!("failed to add column '{}'", field.name))?;

        added.push(field.name.clone());
    }

    if !added.is_empty() {
        info!("Registered {} new dataset columns", added.len());
    }

    Ok(added)
}

/// Counts rows where a column holds a non-null value.
pub async fn count_filled_rows(pool: &sqlx::PgPool, column: &str) -> Result<i64> {
    validate_identifier(column)?;

    let sql = format!("SELECT COUNT(\"{column}\") FROM dataset");
    let count: Option<i64> = sqlx::query_scalar(&sql)
        .fetch_one(pool)
        .await
        .with_context(|| format!("failed to count rows for column '{column}'"))?;

    Ok(count.unwrap_or(0))
}

/// Outcome of comparing the dataset contents against what training needs.
#[derive(Debug, Clone, Default)]
pub struct CompletenessReport {
    /// Columns that do not exist in the dataset at all.
    pub missing_columns: Vec<String>,
    /// Existing columns with fewer filled rows than required: (column, rows).
    pub insufficient_columns: Vec<(String, i64)>,
    pub min_rows: usize,
}

impl CompletenessReport {
    pub fn is_complete(&self) -> bool {
        self.missing_columns.is_empty() && self.insufficient_columns.is_empty()
    }

    /// Human-readable summary used for error reporting.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();

        if !self.missing_columns.is_empty() {
            parts.push(format!(
                "missing columns: {}",
                self.missing_columns.join(", ")
            ));
        }
        if !self.insufficient_columns.is_empty() {
            let details = self
                .insufficient_columns
                .iter()
                .map(|(column, rows)| format!("{column} ({rows}/{} rows)", self.min_rows))
                .collect::<Vec<_>>();
            parts.push(format!("insufficient data: {}", details.join(", ")));
        }

        if parts.is_empty() {
            "all required data is present".to_string()
        } else {
            parts.join("; ")
        }
    }
}

/// Verifies that the dataset holds enough data for every required field.
pub async fn check_completeness(
    pool: &sqlx::PgPool,
    required: &[String],
    min_rows: usize,
) -> Result<CompletenessReport> {
    let existing = SQLStandart::dataset_columns(pool).await?;
    let mut report = CompletenessReport {
        min_rows,
        ..Default::default()
    };

    for column in required {
        if !existing.contains(column) {
            report.missing_columns.push(column.clone());
            continue;
        }

        let rows = count_filled_rows(pool, column).await?;
        if (rows as usize) < min_rows {
            if rows == 0 {
                warn!("Column '{column}' exists but holds no values yet");
            }
            report.insufficient_columns.push((column.clone(), rows));
        }
    }

    Ok(report)
}