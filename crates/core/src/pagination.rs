use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::validation::{IssueCode, ValidationIssue};

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

/// Position after the last row of a page: its sort value, its id as the tie-break, and the order the
/// page was read in. Clients treat the encoded form as opaque.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor<S> {
    #[serde(rename = "s")]
    pub sort_value: S,
    #[serde(rename = "id")]
    pub last_id: i64,
    #[serde(rename = "o")]
    pub order: SortOrder,
}

impl<S: Serialize + DeserializeOwned> Cursor<S> {
    pub fn encode(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("a cursor always serializes"))
    }

    /// Refuses a cursor from a page in the other order, so a client cannot mix directions.
    pub fn decode(value: &str, expected: SortOrder) -> Result<Self, ValidationIssue> {
        let cursor: Self = BASE64_URL_SAFE_NO_PAD
            .decode(value.trim_end_matches('='))
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .ok_or_else(|| {
                ValidationIssue::new("cursor", IssueCode::InvalidFormat, "is not a valid cursor")
            })?;
        if cursor.order != expected {
            let order = cursor.order.into_str();
            let message = format!("was issued for order={order} and cannot be used with this request");
            return Err(ValidationIssue::new("cursor", IssueCode::InvalidState, message));
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{Timestamp, parse_instant};

    #[test]
    fn cursor_survives_a_round_trip_and_rejects_the_other_order() {
        let cursor = Cursor {
            sort_value: parse_instant("2026-01-02T03:04:05.123456Z").expect("instant"),
            last_id: 7,
            order: SortOrder::Desc,
        };
        let encoded = cursor.encode();
        assert_eq!(Cursor::<Timestamp>::decode(&encoded, SortOrder::Desc), Ok(cursor));
        let refused = Cursor::<Timestamp>::decode(&encoded, SortOrder::Asc).expect_err("wrong order");
        assert_eq!(refused.message, "was issued for order=desc and cannot be used with this request");
        assert!(Cursor::<Timestamp>::decode("nonsense", SortOrder::Asc).is_err());
    }
}
