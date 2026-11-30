// SPDX-License-Identifier: Apache-2.0

//! The verdict cache of the judge (SMA-857 D9). A bounded map per process: the oldest entry goes
//! out first, and an entry expires after the TTL. The time comes from an injected clock.
//!
//! The key is a blake3 `derive_key` hash over the org, the model, the prompt version, a digest of
//! the message text, the tool, the arguments and the sorted earlier findings. Each field has its
//! byte length as a `u64` in front, so two splits of the same bytes give different keys (A6).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use paigasus_gateway_core::MessageText;
use uuid::Uuid;

use crate::domain::judge::{Category, JudgeFinding};
use crate::domain::limits::Clock;

/// The `derive_key` context of the cache key.
const KEY_CONTEXT: &str = "paigasus-gateway judge cache v1";

/// What the cache keeps of a verdict: enough to give the same finding and evidence again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CachedVerdict {
    pub block: bool,
    pub score: f64,
    pub category: Category,
}

/// The entries and their insert order.
struct Inner {
    /// The verdict, its insert time and its insert number.
    map: HashMap<[u8; 32], (CachedVerdict, SystemTime, u64)>,
    /// The keys in insert order, with their insert number. A record whose number is not the number
    /// in `map` is stale: its key expired or was put again. Its length is at most `2 × entries`.
    order: VecDeque<([u8; 32], u64)>,
    next: u64,
}

impl Inner {
    /// True when `(key, seq)` is the record of a live entry.
    fn live(&self, key: &[u8; 32], seq: u64) -> bool {
        self.map.get(key).is_some_and(|(_, _, s)| *s == seq)
    }
}

/// The bounded verdict cache. `entries == 0` turns it off.
pub struct JudgeCache {
    entries: usize,
    ttl: Duration,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl JudgeCache {
    /// A cache of at most `entries` verdicts, each kept for `ttl`.
    #[must_use]
    pub fn new(entries: usize, ttl: Duration, clock: Arc<dyn Clock>) -> Self {
        Self {
            entries,
            ttl,
            clock,
            inner: Mutex::new(Inner {
                map: HashMap::new(),
                order: VecDeque::new(),
                next: 0,
            }),
        }
    }

    /// The cache key of one judge input (D9).
    #[must_use]
    pub fn key(org: Uuid, model_id: &str, prompt_version: &str, messages: &MessageText, tool: &str, args: &str, findings: &[JudgeFinding]) -> [u8; 32] {
        let mut h = blake3::Hasher::new_derive_key(KEY_CONTEXT);
        field(&mut h, org.as_bytes());
        field(&mut h, model_id.as_bytes());
        field(&mut h, prompt_version.as_bytes());
        field(&mut h, message_digest(messages).as_bytes());
        field(&mut h, tool.as_bytes());
        field(&mut h, args.as_bytes());
        let mut sorted: Vec<(&str, &str, &str)> = findings.iter().map(|f| (f.detector.as_str(), f.kind.as_str(), f.severity.as_str())).collect();
        sorted.sort_unstable();
        h.update(&(sorted.len() as u64).to_le_bytes());
        for (detector, kind, severity) in sorted {
            field(&mut h, detector.as_bytes());
            field(&mut h, kind.as_bytes());
            field(&mut h, severity.as_bytes());
        }
        *h.finalize().as_bytes()
    }

    /// The verdict of `key`, when it is in the cache and not expired. An expired entry goes out.
    #[must_use]
    pub fn get(&self, key: &[u8; 32]) -> Option<CachedVerdict> {
        if self.entries == 0 {
            return None;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // The time comes after the lock, so no entry in the map is newer than `now`.
        let now = self.clock.now();
        let (v, at, _) = *inner.map.get(key)?;
        // A clock that went back counts as expired: one more model call, never a stale verdict.
        match now.duration_since(at) {
            Ok(age) if age < self.ttl => Some(v),
            _ => {
                inner.map.remove(key);
                None
            }
        }
    }

    /// Keep the verdict of `key`. The oldest entry goes out when the cache is full.
    pub fn put(&self, key: [u8; 32], v: CachedVerdict) {
        if self.entries == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.clock.now();
        let seq = inner.next;
        inner.next += 1;
        inner.map.insert(key, (v, now, seq));
        inner.order.push_back((key, seq));
        // The oldest live entry goes out only when the map is over the bound. A stale record at the
        // front goes out on the way, and evicts nothing.
        while inner.map.len() > self.entries {
            let Some((old, s)) = inner.order.pop_front() else { break };
            if inner.live(&old, s) {
                inner.map.remove(&old);
            }
        }
        // A full scan for the stale records runs only when `order` holds twice the bound. So it
        // runs at most once for each `entries` puts, and the cost of a put stays O(1) on average.
        if inner.order.len() > 2 * self.entries {
            let Inner { map, order, .. } = &mut *inner;
            order.retain(|(k, s)| map.get(k).is_some_and(|(_, _, live)| live == s));
        }
    }
}

/// Hash one field with its byte length in front.
fn field(h: &mut blake3::Hasher, bytes: &[u8]) {
    h.update(&(bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

/// The digest of the message text: the three parts, each with its length in front. A presence
/// byte comes before the latest user text, so `None` and `Some("")` differ (ruling C18).
fn message_digest(m: &MessageText) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    field(&mut h, m.system.as_bytes());
    field(&mut h, m.first_user.as_bytes());
    match &m.latest_user {
        None => {
            h.update(&[0]);
        }
        Some(latest) => {
            h.update(&[1]);
            field(&mut h, latest.as_bytes());
        }
    }
    h.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_kernel::detect::Severity;

    /// A clock that moves only when the test moves it.
    struct StepClock(Mutex<SystemTime>);

    impl StepClock {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000))))
        }
        fn advance(&self, by: Duration) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for StepClock {
        fn now(&self) -> SystemTime {
            *self.0.lock().unwrap()
        }
    }

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const OTHER_ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);

    fn text(system: &str, first: &str, latest: Option<&str>) -> MessageText {
        MessageText {
            system: Arc::from(system),
            first_user: Arc::from(first),
            latest_user: latest.map(Arc::from),
            cut: false,
        }
    }

    fn finding(detector: &str, kind: &str, severity: Severity) -> JudgeFinding {
        JudgeFinding {
            detector: detector.to_owned(),
            kind: kind.to_owned(),
            severity,
        }
    }

    fn base_findings() -> Vec<JudgeFinding> {
        vec![finding("built_in", "secret_aws", Severity::Medium), finding("hook", "pii_email", Severity::Low)]
    }

    fn base_key() -> [u8; 32] {
        JudgeCache::key(ORG, "m1", "p1", &text("sys", "first", Some("latest")), "shell", "{\"cmd\":\"ls\"}", &base_findings())
    }

    fn verdict(block: bool) -> CachedVerdict {
        CachedVerdict {
            block,
            score: 0.75,
            category: Category::EvalGaming,
        }
    }

    fn cache(entries: usize, clock: Arc<dyn Clock>) -> JudgeCache {
        JudgeCache::new(entries, Duration::from_secs(600), clock)
    }

    #[test]
    fn a_hit_returns_the_verdict() {
        let c = cache(10, StepClock::new());
        c.put(base_key(), verdict(true));
        assert_eq!(c.get(&base_key()), Some(verdict(true)));
    }

    #[test]
    fn each_field_changes_the_key() {
        let base = base_key();
        let t = text("sys", "first", Some("latest"));
        let a = "{\"cmd\":\"ls\"}";
        let f = base_findings();
        let others = [
            ("org", JudgeCache::key(OTHER_ORG, "m1", "p1", &t, "shell", a, &f)),
            ("model", JudgeCache::key(ORG, "m2", "p1", &t, "shell", a, &f)),
            ("prompt version", JudgeCache::key(ORG, "m1", "p2", &t, "shell", a, &f)),
            ("system", JudgeCache::key(ORG, "m1", "p1", &text("sys2", "first", Some("latest")), "shell", a, &f)),
            ("first user", JudgeCache::key(ORG, "m1", "p1", &text("sys", "first2", Some("latest")), "shell", a, &f)),
            ("latest user", JudgeCache::key(ORG, "m1", "p1", &text("sys", "first", Some("latest2")), "shell", a, &f)),
            ("no latest user", JudgeCache::key(ORG, "m1", "p1", &text("sys", "first", None), "shell", a, &f)),
            ("tool", JudgeCache::key(ORG, "m1", "p1", &t, "shell2", a, &f)),
            ("args", JudgeCache::key(ORG, "m1", "p1", &t, "shell", "{\"cmd\":\"rm\"}", &f)),
            ("one finding less", JudgeCache::key(ORG, "m1", "p1", &t, "shell", a, &f[..1])),
            (
                "a finding severity",
                JudgeCache::key(ORG, "m1", "p1", &t, "shell", a, &[f[0].clone(), finding("hook", "pii_email", Severity::Medium)]),
            ),
        ];
        for (field, key) in &others {
            assert_ne!(*key, base, "{field}");
        }
        // C18: an absent latest user text and an empty one give different keys.
        assert_ne!(
            JudgeCache::key(ORG, "m1", "p1", &text("sys", "first", None), "shell", a, &f),
            JudgeCache::key(ORG, "m1", "p1", &text("sys", "first", Some("")), "shell", a, &f),
            "None against Some(\"\")"
        );
        // The same input gives the same key.
        assert_eq!(base_key(), base);
    }

    #[test]
    fn two_splits_with_the_same_concatenation_differ() {
        let t = text("sys", "first", None);
        assert_ne!(JudgeCache::key(ORG, "m1", "p1", &t, "ab", "c", &[]), JudgeCache::key(ORG, "m1", "p1", &t, "a", "bc", &[]));
        assert_ne!(
            JudgeCache::key(ORG, "m1", "p1", &text("ab", "c", None), "t", "x", &[]),
            JudgeCache::key(ORG, "m1", "p1", &text("a", "bc", None), "t", "x", &[]),
            "inside the message digest too"
        );
        assert_ne!(
            JudgeCache::key(ORG, "m1", "p1", &t, "t", "x", &[finding("ab", "c", Severity::Low)]),
            JudgeCache::key(ORG, "m1", "p1", &t, "t", "x", &[finding("a", "bc", Severity::Low)]),
            "inside a finding too"
        );
    }

    #[test]
    fn the_findings_order_does_not_matter() {
        let t = text("sys", "first", Some("latest"));
        let mut reversed = base_findings();
        reversed.reverse();
        assert_eq!(JudgeCache::key(ORG, "m1", "p1", &t, "shell", "{\"cmd\":\"ls\"}", &reversed), base_key());
    }

    #[test]
    fn the_ttl_uses_the_injected_clock() {
        let clock = StepClock::new();
        let c = cache(10, clock.clone());
        c.put(base_key(), verdict(false));
        clock.advance(Duration::from_secs(599));
        assert_eq!(c.get(&base_key()), Some(verdict(false)), "599 s: a hit");
        clock.advance(Duration::from_secs(2));
        assert_eq!(c.get(&base_key()), None, "601 s: a miss");
    }

    #[test]
    fn the_size_bound_evicts_the_oldest() {
        let c = cache(2, StepClock::new());
        let (a, b, d) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        c.put(a, verdict(true));
        c.put(b, verdict(false));
        c.put(d, verdict(true));
        assert_eq!(c.get(&a), None, "the oldest went out");
        assert_eq!(c.get(&b), Some(verdict(false)));
        assert_eq!(c.get(&d), Some(verdict(true)));
    }

    #[test]
    fn a_stale_order_record_does_not_evict_a_live_entry() {
        let c = cache(2, StepClock::new());
        let (a, b, d) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        c.put(a, verdict(true));
        c.put(a, verdict(false));
        c.put(b, verdict(true));
        assert_eq!(c.get(&a), Some(verdict(false)), "the first record of a is stale: dropping it evicts nothing");
        assert_eq!(c.get(&b), Some(verdict(true)));
        c.put(d, verdict(true));
        assert_eq!(c.get(&a), None, "a is now the oldest live entry");
        assert_eq!(c.get(&b), Some(verdict(true)));
        assert_eq!(c.get(&d), Some(verdict(true)));
    }

    #[test]
    fn replacing_a_key_does_not_evict_a_live_entry() {
        let c = cache(2, StepClock::new());
        let (a, b, d) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        c.put(a, verdict(true));
        c.put(b, verdict(true));
        c.put(b, verdict(false));
        assert_eq!(c.get(&a), Some(verdict(true)), "two keys fit: a stays");
        assert_eq!(c.get(&b), Some(verdict(false)), "the new verdict of b");
        c.put(d, verdict(true));
        assert_eq!(c.get(&a), None, "a third key evicts the oldest");
        assert_eq!(c.get(&b), Some(verdict(false)));
        assert_eq!(c.get(&d), Some(verdict(true)));
    }

    #[test]
    fn a_refreshed_expired_entry_keeps_the_insert_order() {
        let clock = StepClock::new();
        let c = cache(2, clock.clone());
        let (a, b, d) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        c.put(a, verdict(true));
        c.put(b, verdict(true));
        clock.advance(Duration::from_secs(601));
        assert_eq!(c.get(&a), None, "a expired and went out");
        c.put(a, verdict(false));
        assert_eq!(c.get(&a), Some(verdict(false)), "the refresh of a evicts nothing: two keys fit");
        c.put(d, verdict(true));
        assert_eq!(c.get(&a), Some(verdict(false)), "a is newer than b");
        assert_eq!(c.get(&d), Some(verdict(true)));
        let inner = c.inner.lock().unwrap();
        assert!(!inner.map.contains_key(&b), "b is the oldest live entry, so it went out");
    }

    /// Each refresh of an expired entry leaves one stale record. The records stay bounded, and the
    /// map never holds more than `entries`.
    #[test]
    fn the_order_records_stay_bounded_under_refreshes() {
        let clock = StepClock::new();
        let c = cache(3, clock.clone());
        let keys = [[1u8; 32], [2u8; 32], [3u8; 32]];
        for round in 0..20 {
            for k in &keys {
                assert_eq!(c.get(k), None, "round {round}: every entry expired");
                c.put(*k, verdict(round % 2 == 0));
            }
            clock.advance(Duration::from_secs(601));
            let inner = c.inner.lock().unwrap();
            assert!(inner.order.len() <= 6, "round {round}: {} records", inner.order.len());
            assert!(inner.map.len() <= 3);
        }
    }

    #[test]
    fn zero_entries_turns_the_cache_off() {
        let c = cache(0, StepClock::new());
        c.put(base_key(), verdict(true));
        assert_eq!(c.get(&base_key()), None);
    }
}
