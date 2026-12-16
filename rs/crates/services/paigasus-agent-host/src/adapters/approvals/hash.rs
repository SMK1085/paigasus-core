// SPDX-License-Identifier: Apache-2.0

//! The args hash of a deferred tool call: SHA-256 over the RFC 8785 text of the arguments.
//!
//! The caller gives the arguments in the form that Postgres stores and gives back from `jsonb`.
//! Then a change that `jsonb` makes cannot make two hashes of one call differ.

use aws_lc_rs::digest::{SHA256, digest};
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::jcs::to_jcs;
use serde_json::Value;

/// SHA-256 of the RFC 8785 text of `args`.
#[must_use]
pub fn args_hash(args: &Value) -> ArgsHash {
    let text = to_jcs(args);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest(&SHA256, text.as_bytes()).as_ref());
    ArgsHash::from_bytes(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::Digest;

    #[test]
    fn the_hash_ignores_key_order() {
        let a: Value = serde_json::from_str(r#"{"b":[1,{"y":2,"x":1}],"a":"t"}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"a":"t","b":[1,{"x":1,"y":2}]}"#).unwrap();
        assert_eq!(args_hash(&a), args_hash(&b));
        assert_ne!(args_hash(&a), args_hash(&json!({"a": "t", "b": [1, {"x": 1, "y": 3}]})));
    }

    #[test]
    fn the_hash_matches_the_sha2_oracle() {
        let args = json!({"to": "a@example.test", "n": 1.5e3, "s": "é\u{1}", "list": [true, null]});
        let oracle: [u8; 32] = sha2::Sha256::digest(to_jcs(&args).as_bytes()).into();
        assert_eq!(args_hash(&args).as_bytes(), &oracle);
        // The empty object: a fixed vector, so a change of the JCS text also shows here.
        assert_eq!(args_hash(&json!({})).to_hex(), "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a");
    }

    /// C46: the resolution step parses the stored text again. Without the `float_roundtrip`
    /// feature, serde_json parses `1.5777777777770001` to a different `f64` (the low bit
    /// changes), so the two hashes of one call differ. `1.5` is the control.
    #[test]
    fn a_float_keeps_its_hash_through_the_json_text() {
        for text in ["1.5777777777770001", "1.2345678901234567e-300", "1.5"] {
            let exact: f64 = text.parse().expect("number");
            let args = json!({ "n": exact });
            let back: Value = serde_json::from_str(&serde_json::to_string(&args).expect("text")).expect("json");
            assert_eq!(back["n"].as_f64().map(f64::to_bits), Some(exact.to_bits()), "the bits of {text}");
            assert_eq!(args_hash(&back), args_hash(&args), "the hash of {text}");
        }
    }
}
