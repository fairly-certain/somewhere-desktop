//! Shared JSON field extraction helpers for decoding `swd` View and Operation payloads.

use serde_json::Value;

/// Extracts a trimmed, non-empty string field from `v`.
pub(crate) fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Extracts the string elements of an array field from `v`, ignoring non-string items.
pub(crate) fn str_vec_field(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn str_field_trims_and_rejects_empty() {
        let v = json!({"name": "  alpha  ", "blank": "   ", "num": 4});
        assert_eq!(str_field(&v, "name").as_deref(), Some("alpha"));
        assert_eq!(str_field(&v, "blank"), None);
        assert_eq!(str_field(&v, "num"), None);
        assert_eq!(str_field(&v, "missing"), None);
    }

    #[test]
    fn str_vec_field_keeps_strings_only() {
        let v = json!({"items": ["a", 2, null, "b"]});
        assert_eq!(str_vec_field(&v, "items"), vec!["a", "b"]);
        assert!(str_vec_field(&v, "missing").is_empty());
        assert!(str_vec_field(&json!({"items": "a"}), "items").is_empty());
    }
}
