pub fn percent_accuracy(y_true: &[f64], y_pred: &[f64]) -> f64 {
    if y_true.is_empty() {
        return 0.0;
    }

    let mut percent = 0.0;

    for (y, p) in y_true.iter().zip(y_pred.iter()) {
        percent += ((y - p) / y).abs();
    }

    percent as f64 / y_true.len() as f64
}
