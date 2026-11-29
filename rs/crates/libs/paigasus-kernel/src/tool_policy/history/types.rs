// SPDX-License-Identifier: Apache-2.0
//! The history condition types (SMA-753 spec P1).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use uuid::Uuid;

use super::fields::{Digest, FieldPath, Fields, KeyId, Scalar};

/// The longest window that the history keeps, in milliseconds (25 hours, design D10).
pub const RETENTION_MS: u64 = 90_000_000;

/// The most sets that one reserve reads (spec P4). One value, here: the gateway re-exports it.
/// A `catalog` tool set that would expand to more tools reads the `Every` set instead.
pub const MAX_READ_SETS: usize = 64;

/// The policy set that a condition comes from.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Floor,
    Tenant,
}

impl Part {
    /// The metric label.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Tenant => "tenant",
        }
    }
}

/// The events that a condition reads. The order is the declaration order (the read plan sorts by it).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    Session,
    Principal,
    Key,
}

/// The kind of a history event.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    Request,
    Response,
}

/// A comparison operator.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CmpOp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
    Ne,
}

impl CmpOp {
    /// `a <op> b`.
    pub fn apply(&self, a: i64, b: i64) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Eq => a == b,
            Self::Ge => a >= b,
            Self::Gt => a > b,
            Self::Ne => a != b,
        }
    }
}

/// The tool that a predicate matches.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolMatch {
    /// The name key of one tool.
    NameKey(String),
    /// Any tool of the tenant catalog.
    AnyCatalogTool,
}

/// The literal of a field test.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal {
    Long(i64),
    /// A string, bool or decimal before `Condition::bind_digests` (plan decision D-A).
    Unbound(Scalar),
    /// The digests of the literal, one for each known key id, current key first.
    Digests(Vec<(KeyId, Digest)>),
}

/// A comparison of the value at one path with a literal.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldTest {
    pub path: FieldPath,
    pub op: CmpOp,
    pub literal: Literal,
}

impl FieldTest {
    pub fn new(path: FieldPath, op: CmpOp, literal: Literal) -> Self {
        Self { path, op, literal }
    }
}

/// A predicate on one event.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    EventKind(EventKind),
    Tool(ToolMatch),
    Field(FieldTest),
    AllOf(Box<Predicate>, Box<Predicate>),
    AnyOf(Box<Predicate>, Box<Predicate>),
    Not(Box<Predicate>),
}

/// The aggregate of a condition over its window.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Formerly { predicate: Predicate },
    CountWithin { predicate: Predicate, op: CmpOp, threshold: i64 },
    SumWithin { predicate: Predicate, path: FieldPath, op: CmpOp, threshold: i64 },
}

impl Shape {
    /// The predicate of the shape.
    pub fn predicate(&self) -> &Predicate {
        match self {
            Self::Formerly { predicate } | Self::CountWithin { predicate, .. } | Self::SumWithin { predicate, .. } => predicate,
        }
    }
}

/// One history condition. Its value is the Bool of the slot `slot`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub slot: String,
    pub part: Part,
    pub scope: Scope,
    pub window_ms: u64,
    pub shape: Shape,
}

impl Condition {
    pub fn new(slot: impl Into<String>, part: Part, scope: Scope, window_ms: u64, shape: Shape) -> Self {
        Self {
            slot: slot.into(),
            part,
            scope,
            window_ms,
            shape,
        }
    }
}

/// The tool of a window set.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SetTool {
    Tool(String),
    /// The set of every event of the scope.
    Every,
}

/// One stored history event.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: Uuid,
    pub ts_ms: u64,
    pub kind: EventKind,
    pub tool: String,
    pub fields: Fields,
    /// The id of the key that made the digests of `fields`.
    pub key: Option<KeyId>,
}

impl Event {
    pub fn new(id: Uuid, ts_ms: u64, kind: EventKind, tool: impl Into<String>, fields: Fields, key: Option<KeyId>) -> Self {
        Self {
            id,
            ts_ms,
            kind,
            tool: tool.into(),
            fields,
            key,
        }
    }
}

/// The events of one set from the reserve reply, and its truncation state (spec P4).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSet {
    pub scope: Scope,
    pub tool: SetTool,
    pub events: Vec<Event>,
    /// The time of the newest event that the store removed from the set, if any.
    pub mark_ms: Option<u64>,
    /// The reply holds only a part of the set.
    pub truncated: bool,
}

impl WindowSet {
    pub fn new(scope: Scope, tool: SetTool, events: Vec<Event>, mark_ms: Option<u64>, truncated: bool) -> Self {
        Self {
            scope,
            tool,
            events,
            mark_ms,
            truncated,
        }
    }
}

/// The sets of the reserve reply, or the reason that no set is available.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window(pub(super) Result<Vec<WindowSet>, MissingReason>);

impl Window {
    pub fn new(sets: Vec<WindowSet>) -> Self {
        Self(Ok(sets))
    }

    /// No set is available: every condition that passes the pre-checks is missing with `reason`.
    pub fn unavailable(reason: MissingReason) -> Self {
        Self(Err(reason))
    }
}

/// The tool catalog of the tenant set, when it is known.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog(pub(super) Option<HashSet<String>>);

impl Catalog {
    pub fn known(names: impl IntoIterator<Item = String>) -> Self {
        Self(Some(names.into_iter().collect()))
    }

    pub fn unknown() -> Self {
        Self(None)
    }

    /// The tool names of the catalog, or `None` when the catalog is not known.
    pub fn names(&self) -> Option<&HashSet<String>> {
        self.0.as_ref()
    }

    /// `None` when the catalog is not known.
    pub fn contains(&self, name: &str) -> Option<bool> {
        self.0.as_ref().map(|names| names.contains(name))
    }
}

/// The Bool value of each slot that has a value. A missing slot is absent.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots(BTreeMap<String, bool>);

impl Slots {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, slot: impl Into<String>, value: bool) {
        self.0.insert(slot.into(), value);
    }

    pub fn get(&self, slot: &str) -> Option<bool> {
        self.0.get(slot).copied()
    }

    /// The slots in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.0.iter().map(|(k, v)| (k.as_str(), *v))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Why a slot has no value.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MissingReason {
    Disabled,
    Store,
    NoSession,
    Truncated,
    Unknown,
    Retention,
    NoKey,
    Catalog,
}

impl MissingReason {
    /// Each reason once, in the order of the metric labels.
    pub const ALL: [MissingReason; 8] = [
        Self::Disabled,
        Self::Store,
        Self::NoSession,
        Self::Truncated,
        Self::Unknown,
        Self::Retention,
        Self::NoKey,
        Self::Catalog,
    ];

    /// The metric label.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Store => "store",
            Self::NoSession => "no_session",
            Self::Truncated => "truncated",
            Self::Unknown => "unknown",
            Self::Retention => "retention",
            Self::NoKey => "no_key",
            Self::Catalog => "catalog",
        }
    }
}

/// A slot with no value, and the reason.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub slot: String,
    pub part: Part,
    pub reason: MissingReason,
}

impl Missing {
    pub fn new(slot: impl Into<String>, part: Part, reason: MissingReason) -> Self {
        Self { slot: slot.into(), part, reason }
    }
}

/// The result of `evaluate`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub slots: Slots,
    pub missing: Vec<Missing>,
}

impl Evaluation {
    pub fn new(slots: Slots, missing: Vec<Missing>) -> Self {
        Self { slots, missing }
    }
}

/// The tools that a predicate can match: the named tools, the catalog tools when `catalog`, and
/// every tool when `every`.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolSet {
    pub names: BTreeSet<String>,
    /// The predicate holds `AnyCatalogTool`.
    pub catalog: bool,
    pub every: bool,
}

impl ToolSet {
    pub fn new(names: BTreeSet<String>, catalog: bool, every: bool) -> Self {
        Self { names, catalog, every }
    }

    /// The condition reads the `Every` set (and all sets of its scope): when `every`, or when
    /// `catalog` and the catalog is not known, or when `catalog` and the named tools and the
    /// catalog tools together are more than `MAX_READ_SETS`. One set per tool would then pass the
    /// read limit of the store, and the sets past it would come back truncated on every read. The
    /// `Every` set holds every tool, and the evaluator still matches each event against the
    /// catalog, so the result stays exact. `ReadPlan::of` and `FieldPlan::of` use the same rule.
    pub fn requires_every(&self, catalog: &Catalog) -> bool {
        if self.every {
            return true;
        }
        if !self.catalog {
            return false;
        }
        match &catalog.0 {
            None => true,
            Some(names) => names.len() + self.names.iter().filter(|n| !names.contains(*n)).count() > MAX_READ_SETS,
        }
    }

    /// The tools of the set as the store keys them: `None` for the `Every` set (when
    /// `requires_every`), else the named tools and, when `catalog`, each catalog tool. The one
    /// expansion of a tool set: `ReadSets::of` and the plans of the gateway use it.
    pub fn read_tools(&self, catalog: &Catalog) -> Option<BTreeSet<String>> {
        if self.requires_every(catalog) {
            return None;
        }
        let mut names = self.names.clone();
        if self.catalog {
            names.extend(catalog.names().into_iter().flatten().cloned());
        }
        Some(names)
    }
}

/// The sets that each condition reads (SMA-867 § 6.5). The one place of the fallback rule:
/// `ReadPlan::of` and `evaluate` both use it, so the plan and the evaluator read the same sets.
///
/// The rule, in this order:
/// 1. Each condition starts with `{Every}` when `requires_every`, else with its named tools and,
///    when `catalog`, each catalog tool.
/// 2. For each scope in the order Session, Principal, Key: while the total passes
///    `MAX_READ_SETS`, every `catalog` condition of that scope reads `{Every}`.
/// 3. If the total still passes `MAX_READ_SETS`, for each scope in the same order: every
///    condition of that scope reads `{Every}`.
///
/// The `Every` set holds every tool and the evaluator still matches each event against the
/// predicate, so a fallback does not change a result. It only reads more events.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadSets {
    /// (scope, the tool set has `catalog`, the sets) per condition, in condition order.
    conditions: Vec<(Scope, bool, BTreeSet<SetTool>)>,
    fell_back: bool,
}

impl ReadSets {
    pub fn of(conditions: &[Condition], catalog: &Catalog) -> Self {
        let mut out = Self {
            conditions: conditions
                .iter()
                .map(|c| {
                    let tools = c.tools();
                    let sets = match tools.read_tools(catalog) {
                        None => BTreeSet::from([SetTool::Every]),
                        Some(names) => names.into_iter().map(SetTool::Tool).collect(),
                    };
                    (c.scope, tools.catalog, sets)
                })
                .collect(),
            fell_back: false,
        };
        for catalog_only in [true, false] {
            for scope in [Scope::Session, Scope::Principal, Scope::Key] {
                if !out.over() {
                    return out;
                }
                out.move_to_every(scope, catalog_only);
            }
        }
        out
    }

    /// The sets of the condition at `index`: `{Every}`, or its named (and catalog) tool sets.
    ///
    /// # Panics
    ///
    /// When `index` is not the index of a condition of `of`.
    pub fn sets(&self, index: usize) -> &BTreeSet<SetTool> {
        &self.conditions[index].2
    }

    /// At least one condition moved to the `Every` set of its scope.
    pub fn fell_back(&self) -> bool {
        self.fell_back
    }

    /// The number of distinct (scope, set) pairs over all conditions.
    pub fn total(&self) -> usize {
        self.conditions.iter().flat_map(|(scope, _, sets)| sets.iter().map(move |t| (*scope, t))).collect::<BTreeSet<_>>().len()
    }

    /// The number of conditions.
    pub fn len(&self) -> usize {
        self.conditions.len()
    }

    /// No condition.
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// `total() > MAX_READ_SETS`. The sum of the set counts is an upper bound of the total, so a
    /// small plan needs no distinct count.
    fn over(&self) -> bool {
        self.conditions.iter().map(|(_, _, sets)| sets.len()).sum::<usize>() > MAX_READ_SETS && self.total() > MAX_READ_SETS
    }

    fn move_to_every(&mut self, scope: Scope, catalog_only: bool) {
        for (s, catalog, sets) in &mut self.conditions {
            if *s == scope && (*catalog || !catalog_only) && !(sets.len() == 1 && sets.contains(&SetTool::Every)) {
                *sets = BTreeSet::from([SetTool::Every]);
                self.fell_back = true;
            }
        }
    }
}
