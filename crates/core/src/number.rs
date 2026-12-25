use rust_decimal::{Decimal, RoundingStrategy};

const SCALAR_DECIMALS: u32 = 6;

/// Six decimal places hold every health metric's real precision and drop binary floating-point noise
/// such as 62.861000000000004.
pub fn round_to_scalar_precision(value: f64) -> f64 {
    round_half_even(value, SCALAR_DECIMALS)
}

/// Rounds the shortest decimal form of `value`, not its exact binary value, so 0.125 and 0.135 are both ties.
pub fn round_half_even(value: f64, decimals: u32) -> f64 {
    let text = value.to_string();
    let fraction_len = text.split_once('.').map_or(0, |(_, fraction)| fraction.len());
    if fraction_len <= decimals as usize {
        return value;
    }
    text.parse::<Decimal>()
        .ok()
        .and_then(|decimal| {
            decimal
                .round_dp_with_strategy(decimals, RoundingStrategy::MidpointNearestEven)
                .to_string()
                .parse()
                .ok()
        })
        .unwrap_or(value)
}

/// Rounds to the nearest integer with ties towards positive infinity.
pub fn round_half_up(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_floating_point_noise_and_breaks_ties_to_even() {
        assert_eq!(round_to_scalar_precision(62.861000000000004), 62.861);
        assert_eq!(round_to_scalar_precision(0.1234565), 0.123456);
        assert_eq!(round_to_scalar_precision(0.1234575), 0.123458);
        assert_eq!(round_to_scalar_precision(-1.00000051), -1.000001);
        assert_eq!(round_to_scalar_precision(1e300), 1e300);
        assert_eq!(round_to_scalar_precision(1e-9), 0.0);
        assert_eq!(round_half_even(0.135, 2), 0.14);
        assert_eq!(round_half_even(0.125, 2), 0.12);
    }

    #[test]
    fn rounds_integer_ties_up() {
        assert_eq!(round_half_up(2.5), 3);
        assert_eq!(round_half_up(-2.5), -2);
        assert_eq!(round_half_up(2.4), 2);
    }
}
