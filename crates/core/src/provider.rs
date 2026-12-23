use std::fmt;

/// A provider's stored spelling, such as `google_health`. Routes and provider descriptors use the wire
/// spelling with hyphens.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, sqlx::Type)]
#[sqlx(transparent)]
pub struct ProviderCode(String);

pub const GOOGLE_HEALTH: &str = "google_health";
pub const HEALTH_CONNECT: &str = "health_connect";
pub const WITHINGS: &str = "withings";
pub const HEVY: &str = "hevy";

impl ProviderCode {
    /// Folds either spelling into the stored one.
    pub fn new(code: &str) -> Self {
        Self(code.trim().to_lowercase().replace('-', "_"))
    }

    pub fn is_well_formed(&self) -> bool {
        !self.0.is_empty()
            && self.0.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn wire(&self) -> String {
        self.0.replace('_', "-")
    }
}

impl fmt::Display for ProviderCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
