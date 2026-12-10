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

/// Splits a PostgreSQL URL into everything before the database name and the
/// database name itself.
///
/// Supports `postgresql://user:pass@host:port/dbname[?params]`. The database
/// name is the path segment after the last slash of the authority.
fn split_database_url(url: &str) -> Result<(String, String)> {
    let (scheme, without_scheme) = if let Some(rest) = url.strip_prefix("postgresql://") {
        ("postgresql", rest)
    } else if let Some(rest) = url.strip_prefix("postgres://") {
        ("postgres", rest)
    } else {
        return Err(anyhow!("DATABASE_URL must start with postgresql://"));
    };

    let (authority, database) = without_scheme
        .split_once('/')
        .ok_or_else(|| anyhow!("DATABASE_URL must contain a database name"))?;

    if authority.is_empty() || database.is_empty() {
        return Err(anyhow!("DATABASE_URL is missing the host or database name"));
    }

    // Strip any query parameters from the database name segment.
    let database = database
        .split(['?', '&'])
        .next()
        .unwrap_or(database)
        .to_string();

    Ok((format!("{scheme}://{authority}/"), database))
}

/// Creates the target database when it does not exist yet, using the
/// server's default `postgres` maintenance database.
///
/// Together with [`ensure_dataset_table`] this means the whole storage layer
/// bootstraps itself from a single `DATABASE_URL` in `.env`: an empty server
/// becomes a fully usable project database on first startup.
pub async fn ensure_database(url: &str) -> Result<()> {
    let (prefix, database) = split_database_url(url)?;

    validate_identifier(&database)
        .with_context(|| format!("invalid database name '{database}' in DATABASE_URL"))?;

    // Fast path: the database is already reachable.
    if let Ok(pool) = sqlx::PgPool::connect(url).await {
        pool.close().await;
        return Ok(());
    }

    // The database itself is missing: create it through the maintenance
    // database that every PostgreSQL server provides.
    let maintenance = sqlx::PgPool::connect(&format!("{prefix}postgres"))
        .await
        .context(
            "failed to reach the PostgreSQL server; check that it runs and DATABASE_URL is correct",
        )?;

    // CREATE DATABASE cannot run inside parameters, so identifiers are the
    // only thing interpolated — and they are strictly validated above.
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&maintenance)
        .await
        .with_context(|| format!("failed to create database '{database}'"))?;

    maintenance.close().await;
    info!("Database '{database}' was created automatically");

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_standard_database_urls() {
        let (prefix, database) =
            split_database_url("postgresql://postgres:secret@localhost:5432/candles").unwrap();
        assert_eq!(prefix, "postgresql://postgres:secret@localhost:5432/");
        assert_eq!(database, "candles");
    }

    #[test]
    fn accepts_the_postgres_scheme_and_strips_parameters() {
        let (prefix, database) = split_database_url("postgres://user@host/db?sslmode=disable").unwrap();
        assert_eq!(prefix, "postgres://user@host/");
        assert_eq!(database, "db");
    }

    #[test]
    fn rejects_malformed_urls() {
        assert!(split_database_url("http://localhost/db").is_err());
        assert!(split_database_url("postgresql://localhost").is_err());
        assert!(split_database_url("postgresql://localhost/").is_err());
    }

    #[test]
    fn validates_database_identifiers() {
        assert!(validate_identifier("candles").is_ok());
        assert!(validate_identifier("ctex_rs_2").is_ok());
        assert!(validate_identifier("bad-name").is_err());
        assert!(validate_identifier("drop; table").is_err());
        assert!(validate_identifier("1abc").is_err());
    }
}