// SPDX-License-Identifier: Apache-2.0

//! Canonical JSON key order.
//!
//! Cedar turns on the `serde_json` feature `preserve_order` in this build. A `serde_json::Map`
//! then keeps the insertion order of its keys. Postgres jsonb stores keys in another order. A
//! model request must have the same bytes for the same content on every turn, or the prompt cache
//! misses. So each JSON value that goes into a model request goes through [`canonical_json`].

use serde_json::{Map, Value};

/// Rebuild every object of `value`, recursively, with its keys inserted in sorted (byte) order.
/// This is the order that a `serde_json::Map` without `preserve_order` gives.
#[must_use]
pub fn canonical_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, canonical_json(v))).collect::<Map<String, Value>>())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical_json).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsorted() -> Value {
        let mut inner = Map::new();
        inner.insert("z".to_owned(), Value::from(1));
        inner.insert("a".to_owned(), Value::from(2));
        let mut item = Map::new();
        item.insert("type".to_owned(), Value::from("text"));
        item.insert("text".to_owned(), Value::from("hi"));
        let mut outer = Map::new();
        outer.insert("role".to_owned(), Value::from("user"));
        outer.insert("content".to_owned(), Value::Array(vec![Value::Object(item)]));
        outer.insert("Bz".to_owned(), Value::Object(inner));
        Value::Object(outer)
    }

    #[test]
    fn the_map_keeps_insertion_order_in_this_build() {
        // The precondition of the fix: without `preserve_order` this test is not needed.
        assert_eq!(
            serde_json::to_string(&unsorted()).unwrap(),
            r#"{"role":"user","content":[{"type":"text","text":"hi"}],"Bz":{"z":1,"a":2}}"#
        );
    }

    #[test]
    fn canonical_json_sorts_every_object_recursively() {
        let out = canonical_json(unsorted());
        assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"Bz":{"a":2,"z":1},"content":[{"text":"hi","type":"text"}],"role":"user"}"#);
        assert_eq!(out, unsorted(), "the content does not change");
        assert_eq!(canonical_json(Value::from("x")), Value::from("x"));
    }
}
