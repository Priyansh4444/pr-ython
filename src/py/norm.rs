//! `math.hypot` and `math.dist`, rounded as `CPython` rounds them.

/// A sum or product and its rounding error.
fn fast_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    (sum, (a - sum) + b)
}

fn product(a: f64, b: f64) -> (f64, f64) {
    let product = a * b;
    (product, a.mul_add(b, -product))
}

/// The length of a vector of absolute values: the squares of the scaled values are added without
/// loss, and one step of Newton's method corrects the root.
pub fn length(mut values: Vec<f64>) -> f64 {
    let max = values.iter().copied().fold(0.0, f64::max);
    if max.is_infinite() {
        return max;
    }
    if values.iter().any(|value| value.is_nan()) {
        return f64::NAN;
    }
    if max == 0.0 || values.len() <= 1 {
        return max;
    }
    let mut unit = 1.0;
    let mut top = max;
    if max < f64::MIN_POSITIVE {
        // Two to the power of the exponent would overflow.
        unit = f64::MIN_POSITIVE;
        top /= unit;
        for value in &mut values {
            *value /= unit;
        }
    }
    // With the fraction of `top` in [0.5, 1), the power of two above it.
    let exponent = i32::try_from(top.to_bits() >> 52).unwrap_or_default().saturating_sub(1022);
    let half = 2_f64.powi(exponent.saturating_neg().saturating_add(1));
    let mut sum = 1.0;
    let (mut lost_squares, mut lost_sums) = (0.0, 0.0);
    let mut add = |(square, lost): (f64, f64)| {
        let (next, error) = fast_sum(sum, square);
        sum = next;
        lost_squares += lost;
        lost_sums += error;
        sum - 1.0 + (lost_squares + lost_sums)
    };
    let mut total = 0.0;
    for value in values {
        let scaled = value * half * 0.5;
        total = add(product(scaled, scaled));
    }
    let root = total.sqrt();
    let rest = add(product(-root, root));
    (root + rest / (2.0 * root)) / (0.5 * half) * unit
}
