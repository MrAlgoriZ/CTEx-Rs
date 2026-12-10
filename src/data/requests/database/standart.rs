use std::collections::BTreeMap;

/// Suffix appended to a target name to build the name of its prediction column.
pub const PREDICTION_SUFFIX: &str = "_pred";
/// Suffix appended to a target name to build the name of its confidence column.
pub const CONFIDENCE_SUFFIX: &str = "_confidence";

/// A dynamic description of the fields a model is expected to consume and
/// produce.
///
/// `SQLStandart` intentionally knows nothing about specific field names,
/// positions or counts. Every list is supplied by the caller (configuration or
/// database introspection), which makes fields freely addable, removable and
/// renameable without touching the standardisation logic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SQLStandart {
    features: Vec<String>,
    targets: Vec<String>,
}

#[allow(dead_code)]
impl SQLStandart {
    /// An empty standard. Useful for models that do not read from a dataset
    /// themselves (for example an ensemble).
    pub const EMPTY: SQLStandart = SQLStandart {
        features: Vec::new(),
        targets: Vec::new(),
    };

    pub fn new(
        features: impl IntoIterator<Item = impl Into<String>>,
        targets: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut standard = Self::default();
        standard.extend_features(features);
        standard.extend_targets(targets);
        standard
    }

    pub fn empty() -> Self {
        Self::default()
    }

    pub fn features(&self) -> &[String] {
        &self.features
    }

    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    /// All selected fields. Targets come first, matching the historical SQL
    /// layout (`targets..., features...`).
    pub fn columns(&self) -> Vec<String> {
        let mut columns = Vec::with_capacity(self.targets.len() + self.features.len());

        for field in self.targets.iter().chain(self.features.iter()) {
            if !columns.contains(field) {
                columns.push(field.clone());
            }
        }

        columns
    }

    pub fn is_empty(&self) -> bool {
        self.features.is_empty() && self.targets.is_empty()
    }

    pub fn contains_feature(&self, field: &str) -> bool {
        self.features.iter().any(|f| f == field)
    }

    pub fn contains_target(&self, field: &str) -> bool {
        self.targets.iter().any(|t| t == field)
    }

    pub fn add_feature(&mut self, field: impl Into<String>) -> &mut Self {
        let field = field.into();
        if !self.features.contains(&field) {
            self.features.push(field);
        }
        self
    }

    pub fn add_target(&mut self, field: impl Into<String>) -> &mut Self {
        let field = field.into();
        if !self.targets.contains(&field) {
            self.targets.push(field);
        }
        self
    }

    pub fn remove_feature(&mut self, field: &str) -> bool {
        remove_first(&mut self.features, field)
    }

    pub fn remove_target(&mut self, field: &str) -> bool {
        remove_first(&mut self.targets, field)
    }

    pub fn extend_features<I>(&mut self, fields: I) -> &mut Self
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        for field in fields {
            self.add_feature(field);
        }
        self
    }

    pub fn extend_targets<I>(&mut self, fields: I) -> &mut Self
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        for field in fields {
            self.add_target(field);
        }
        self
    }

    /// Extends this standard with another one, keeping the existing order and
    /// ignoring duplicates.
    pub fn merge(&self, other: &SQLStandart) -> SQLStandart {
        let mut merged = self.clone();
        merged.extend_features(other.features.iter().cloned());
        merged.extend_targets(other.targets.iter().cloned());
        merged
    }

    /// Selects this standard's fields from a raw field map.
    pub fn select(&self, data: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
        self.columns()
            .into_iter()
            .filter_map(|column| data.get(&column).copied().map(|value| (column, value)))
            .collect()
    }

    /// The predicted output field names produced by the targets of this
    /// standard (`<target>_pred` and `<target>_confidence`).
    pub fn output_fields(&self) -> Vec<String> {
        let mut fields = Vec::with_capacity(self.targets.len() * 2);
        for target in &self.targets {
            fields.push(get_prediction_name(target));
            fields.push(get_confidence_name(target));
        }
        fields
    }
}

impl From<&[&str]> for SQLStandart {
    fn from(columns: &[&str]) -> Self {
        Self::new(
            columns.iter().map(|column| column.to_string()),
            Vec::<String>::new(),
        )
    }
}

#[allow(dead_code)]
fn remove_first(values: &mut Vec<String>, value: &str) -> bool {
    if let Some(position) = values.iter().position(|item| item == value) {
        values.remove(position);
        true
    } else {
        false
    }
}

/// Builds the prediction field name for any target field.
///
/// This is purely convention based: no target is named anywhere in the code.
pub fn get_prediction_name(field: &str) -> String {
    if field.ends_with(PREDICTION_SUFFIX) {
        field.to_string()
    } else {
        format!("{field}{PREDICTION_SUFFIX}")
    }
}

/// Builds the confidence field name for any target field.
pub fn get_confidence_name(field: &str) -> String {
    if field.ends_with(CONFIDENCE_SUFFIX) {
        field.to_string()
    } else {
        format!("{field}{CONFIDENCE_SUFFIX}")
    }
}

/// Recovers the target name from a prediction or confidence field name.
///
/// Plain target names are returned unchanged, which means final-layer
/// predictions keep working exactly like intermediate ones.
pub fn get_target_name(field: &str) -> String {
    field
        .strip_suffix(CONFIDENCE_SUFFIX)
        .or_else(|| field.strip_suffix(PREDICTION_SUFFIX))
        .unwrap_or(field)
        .to_string()
}

/// Returns `true` when a field is a derived prediction/confidence field.
pub fn is_derived_field(field: &str) -> bool {
    field.ends_with(PREDICTION_SUFFIX) || field.ends_with(CONFIDENCE_SUFFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_naming_does_not_depend_on_known_fields() {
        assert_eq!(get_prediction_name("alpha"), "alpha_pred");
        assert_eq!(get_confidence_name("alpha"), "alpha_confidence");
        assert_eq!(get_target_name("alpha_pred"), "alpha");
        assert_eq!(get_target_name("alpha_confidence"), "alpha");
        assert_eq!(get_target_name("alpha"), "alpha");

        // Idempotent: already suffixed names are not suffixed twice.
        assert_eq!(get_prediction_name("alpha_pred"), "alpha_pred");
        assert_eq!(get_confidence_name("alpha_confidence"), "alpha_confidence");
    }

    #[test]
    fn standard_can_grow_and_shrink() {
        let mut standard = SQLStandart::new(["f1", "f2"], ["t1"]);

        standard.add_feature("f3");
        standard.add_target("t2");
        assert_eq!(standard.features(), ["f1", "f2", "f3"]);
        assert_eq!(standard.targets(), ["t1", "t2"]);

        assert!(standard.remove_feature("f2"));
        assert!(standard.remove_target("t1"));
        assert!(!standard.remove_target("missing"));

        assert_eq!(standard.features(), ["f1", "f3"]);
        assert_eq!(standard.targets(), ["t2"]);
    }

    #[test]
    fn standard_selects_only_its_own_columns() {
        let standard = SQLStandart::new(["f1", "f2"], ["t1"]);
        let data = BTreeMap::from([
            ("f1".to_string(), 1.0),
            ("f2".to_string(), 2.0),
            ("t1".to_string(), 3.0),
            ("unrelated".to_string(), 4.0),
        ]);

        let selected = standard.select(&data);

        assert_eq!(selected.len(), 3);
        assert_eq!(selected["f1"], 1.0);
        assert_eq!(selected["t1"], 3.0);
        assert!(!selected.contains_key("unrelated"));
    }

    #[test]
    fn columns_keep_targets_first_and_are_deduplicated() {
        let standard = SQLStandart::new(["f1", "f1", "t1", "f2"], ["t1", "t1"]);
        assert_eq!(standard.columns(), ["t1", "f1", "f2"]);
    }

    #[test]
    fn output_fields_follow_any_target_set() {
        let standard = SQLStandart::new(Vec::<String>::new(), ["anything", "another"]);
        assert_eq!(
            standard.output_fields(),
            [
                "anything_pred",
                "anything_confidence",
                "another_pred",
                "another_confidence"
            ]
        );
    }
}
