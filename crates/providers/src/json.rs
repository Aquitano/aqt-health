//! Reads fields of provider JSON. A missing field and one of the wrong type both read as `None`.

use aqt_core::time::{Timestamp, parse_instant};
use serde_json::Value;

pub trait Fields {
    fn object(&self, key: &str) -> Option<&Value>;
    /// The items of an array. Empty when the field is missing.
    fn items(&self, key: &str) -> &[Value];
    /// A string that is not blank.
    fn text(&self, key: &str) -> Option<&str>;
    fn flag(&self, key: &str) -> bool;
    /// A whole number, which may be written as a string.
    fn long(&self, key: &str) -> Option<i64>;
    /// A finite number, which may be written as a string.
    fn double(&self, key: &str) -> Option<f64>;
    fn instant(&self, key: &str) -> Option<Timestamp>;

    fn int(&self, key: &str) -> Option<i32> {
        self.long(key)?.try_into().ok()
    }
}

impl Fields for Value {
    fn object(&self, key: &str) -> Option<&Value> {
        self.get(key).filter(|value| value.is_object())
    }

    fn items(&self, key: &str) -> &[Value] {
        self.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str().filter(|text| !text.trim().is_empty())
    }

    fn flag(&self, key: &str) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or_default()
    }

    fn long(&self, key: &str) -> Option<i64> {
        match self.get(key)? {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
    }

    fn double(&self, key: &str) -> Option<f64> {
        number(self.get(key)?)
    }

    fn instant(&self, key: &str) -> Option<Timestamp> {
        parse_instant(self.text(key)?)
    }
}

pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
    .filter(|number: &f64| number.is_finite())
}
