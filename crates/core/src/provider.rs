//! Codes of the providers the rules in this crate name.

pub const GOOGLE_HEALTH: &str = "google_health";
pub const HEALTH_CONNECT: &str = "health_connect";
pub const WITHINGS: &str = "withings";
pub const HEVY: &str = "hevy";

/// Whether `code` can name a provider: lowercase letters, digits and underscores.
pub fn is_provider_code(code: &str) -> bool {
    !code.is_empty() && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
