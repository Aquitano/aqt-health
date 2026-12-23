//! Reads fields of provider JSON. A missing field and one of the wrong type both read as `None`, so an odd
//! record is skipped instead of failing the whole window.

use std::borrow::Cow;

use serde_json::Value;

pub trait Fields {
    fn object(&self, key: &str) -> Option<&Value>;
    /// The items of an array. Empty when the field is missing.
    fn items(&self, key: &str) -> &[Value];
    /// A string, or a number or boolean as it is written.
    fn text(&self, key: &str) -> Option<Cow<'_, str>>;
    fn flag(&self, key: &str) -> Option<bool>;
    /// A whole number, which may be written as a string.
    fn long(&self, key: &str) -> Option<i64>;
    /// A finite number, which may be written as a string.
    fn double(&self, key: &str) -> Option<f64>;

    fn int(&self, key: &str) -> Option<i32> {
        self.long(key)?.try_into().ok()
    }

    fn non_negative(&self, key: &str) -> Option<i64> {
        self.long(key).filter(|value| *value >= 0)
    }
}

impl Fields for Value {
    fn object(&self, key: &str) -> Option<&Value> {
        self.get(key).filter(|value| value.is_object())
    }

    fn items(&self, key: &str) -> &[Value] {
        self.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn text(&self, key: &str) -> Option<Cow<'_, str>> {
        text(self.get(key)?)
    }

    fn flag(&self, key: &str) -> Option<bool> {
        self.text(key)?.parse().ok()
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
}

pub fn text(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::String(text) => Some(Cow::Borrowed(text)),
        Value::Number(number) => Some(Cow::Owned(number.to_string())),
        Value::Bool(flag) => Some(Cow::Borrowed(if *flag { "true" } else { "false" })),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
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
