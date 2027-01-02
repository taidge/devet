//! Code lenses and document links are lists of provider-owned items that
//! can be resolved individually. Apply the same limits before posting a list
//! to the UI and when decoding a response directly.
use super::{UriFlavor, json_size, navigation};
use serde_json::Value;
use std::borrow::Borrow;

pub(super) const MAX_ITEMS: usize = 2048;
pub(super) const MAX_ITEM_BYTES: usize = 64 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Schema {
    pub(super) method: &'static str,
    pub(super) check: fn(&Value) -> Result<navigation::Range, String>,
}

pub(super) fn bounded(value: &Value) -> Result<(), String> {
    if !value.is_object() || json_size(value, MAX_ITEM_BYTES).is_none() {
        return Err("Invalid or oversized document item".into());
    }
    Ok(())
}

pub(super) fn bounded_reply(value: Value) -> Result<Value, String> {
    bounded(&value)?;
    Ok(value)
}

impl Schema {
    #[cfg(test)]
    pub(super) fn validate_request(self, method: &str, params: &Value) -> Result<(), String> {
        self.validate_request_for(method, params, UriFlavor::Host)
    }

    pub(super) fn validate_request_for(
        self,
        method: &str,
        params: &Value,
        flavor: UriFlavor,
    ) -> Result<(), String> {
        if method == self.method {
            params["textDocument"]["uri"]
                .as_str()
                .and_then(|uri| flavor.decode_uri(uri))
                .ok_or("Expected a local document URI")?;
        } else {
            bounded(params)?;
            (self.check)(params)?;
        }
        Ok(())
    }

    fn valid<T: Borrow<Value>>(self, items: impl Iterator<Item = T>) -> impl Iterator<Item = T> {
        let mut remaining = MAX_TOTAL_BYTES - 1;
        items
            .take(MAX_ITEMS * 4)
            .filter(move |raw| {
                let value = <T as Borrow<Value>>::borrow(raw);
                let limit = MAX_ITEM_BYTES.min(remaining.saturating_sub(1));
                if let Some(size) = json_size(value, limit)
                    && (self.check)(value).is_ok()
                {
                    remaining -= size + 1;
                    true
                } else {
                    false
                }
            })
            .take(MAX_ITEMS)
    }

    pub(super) fn bounded_list(self, value: Value) -> Result<Value, String> {
        match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items) => {
                let mut kept: Vec<_> = self.valid(items.into_iter()).collect();
                kept.shrink_to_fit();
                Ok(Value::Array(kept))
            }
            _ => Err(format!("Expected a list from {}", self.method)),
        }
    }

    pub(super) fn decode(self, value: &Value) -> Result<Vec<Value>, String> {
        match value {
            Value::Null => Ok(Vec::new()),
            Value::Array(items) => Ok(self.valid(items.iter()).cloned().collect()),
            _ => Err(format!("Expected a list from {}", self.method)),
        }
    }
}
