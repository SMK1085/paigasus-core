# Server-side sort and filter, pull request 1a: the contract and the IAM lists (SMA-1134) Implementation Plan

<!-- moon-diagnosis:ok -->

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give seven IAM list RPCs a sort, give four of them a text filter, and make the audit list report the time window that the server used.

**Architecture:** The sort types and the decoded keyset positions are in `paigasus-iam-core`, next to the ports. The application layer of `paigasus-iam` resolves the request to one effective sort, checks the query text and owns the cursor codec. It does this after the authorization. The Postgres adapters select one fixed SQL order for each sort field. The HTTP adapters always pass the default sort.

**Tech Stack:** Protobuf with buf, Rust edition 2024, tonic, SeaORM 2 and sea-query 1, Postgres, cargo nextest, vitest, Moon.

**Spec:** `docs/superpowers/specs/2026-12-31-sma-1134-server-list-sort-filter-design.md`. "Section N" and "rule 5.2.N" below point to it. This plan covers sections 5, 6, 7, 12 (Rust) and the row "1a" of section 13. It does not cover sections 8, 9 and 10.

**Short names:** `$W` = `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/feature+sma-1134-server-side-sort-filter-grouping`, `CORE` = `rs/crates/libs/paigasus-iam-core/src`, `IAM` = `rs/crates/services/paigasus-iam`, `APP` = `IAM/src/application`, `PG` = `IAM/src/adapters/persistence`, `GRPC` = `IAM/src/adapters/grpc`, `HTTP` = `IAM/src/adapters/http`.

## Global Constraints

- Work only in `$W`. Never `cd` to the parent checkout. No new dependency.
- The ADR of section 13 must exist before Task 1 starts. The coordinator writes it. This plan does not.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- No text from a request goes into an SQL statement. A sort field selects one fixed SQL order. Cursor values and the query are typed binds.
- A request without the new fields gets the same rows, the same order and the same cursor format as today.
- The HTTP routes do not change: no new parameter, no new response field, the same status codes and the same order of checks.
- Do not weaken or delete an assertion of an existing test. Two kinds of edit are permitted: an edit that the compiler forces (a new argument, a new struct field), and the edits that a task names. "Deviations and open points" lists the named tests.
- The workspace denies warnings. Each new item needs a user in the same task, or it must be `pub` in a library crate.
- A new Rust file must not hold the string `"invalid-sort"` or `"invalid-cursor"`. In unit tests, assert the `TenancyError` variant. If a file in `src/` must hold the string, add a row to `MANIFEST` in `ci/error-registry/check.py`.
- Comments and proto text are in ASD-STE100: short sentences, active voice, simple tenses, no idiom.
- Before any `moon`, `buf`, `cargo nextest` or `pnpm` command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- **Unit tests:** `( cd $W/rs && cargo nextest run --locked -p paigasus-iam-core -p paigasus-iam --lib <filter> )`.
- **One Docker suite:** `( cd $W/rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test <name> )`.
- **The check at the end of each Rust task:** `( cd $W/rs && cargo fmt --check && cargo clippy --workspace --all-targets --locked -- -D warnings && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam-core -p paigasus-iam )`. Expected: exit 0.
- Commits are conventional, with a workspace scope. Body lines have at most 100 characters. Each message ends with a `Co-Authored-By:` line that names the model that did the work. No `--no-verify`, no amend, no push, no `git stash`. Do not restore a file with `git checkout --`.
- Before each commit, read `git status --short` and stage the files of the task by name.

## Review Focus

1. **A dead letter with no `parked_at`.** It must show as the oldest row in both directions, and a page boundary on it must lose no row and repeat no row. Test in Task 5.
2. **An API key that never expires or was never used.** A sort by that column must put it last in both directions. Test in Task 3.
3. **A search box with only spaces.** The list must show all rows, as with no filter. Tests in Tasks 2 and 4.
4. **A display name with quotes, non-ASCII letters or a length of 2 000 characters as the last row of a page.** The next page must continue after it. Test in Task 4.
5. **An email with a non-ASCII capital letter.** The `EMAIL` sort folds only ASCII. The SQL, the cursor and the in-memory double must agree, so that no page repeats or skips the row. Test in Task 4.

## File Structure

```
contracts/proto/paigasus/common/v1/list.proto       new: SortDirection
contracts/proto/paigasus/common/v1/error.proto      ERROR_REASON_INVALID_SORT = 954
contracts/proto/paigasus/iam/v1/iam.proto           seven sort enums, the request fields, the audit window
CORE/list_sort.rs                                   new: SortDirection, Sort, SortField, the field enums, ListQuery
CORE/ports.rs, audit.rs, dead_letter.rs             changed ports, AuditPage, DeadLetterPosition
APP/list_args.rs                                    new: SortRequest, ListArgs, the query text rule
APP/list_cursor.rs                                  new: the v2 codec, the uuid cursor, the time range check
APP/fakes.rs                                        each in-memory repository implements each sort
PG/list_order.rs                                    new: SQL order and text filter helpers of the offset lists
PG/pg_{organizations,teams,projects,service_accounts,api_keys}.rs   sort and query
PG/pg_{user_directory,dead_letters,audit_log}.rs    sort and keyset; the effective window
IAM/tests/list_sort_pg.rs                           new: sort and query of the five offset lists
IAM/tests/list_sort_plans_pg.rs                     new: EXPLAIN of the EMAIL sort, and the two measurements
IAM/tests/grpc_list_sort.rs                         new: errors and the authorization order over gRPC
```

## Decisions that all tasks use

- **Numbers.** The core number of a sort field equals its proto enum number. The cursor field `s` holds the same number. `ASC` is 1 and `DESC` is 2. A unit test in Task 2 compares the core numbers with the generated enums.
- **`invalid-sort` is number 954**, in the shared range 900 to 999. The agent host emits the same code in pull request 2.
- **The field name in the error.** `InvalidSort("order_by")` when `order_by` is 0 with a direction, or is unknown. `InvalidSort("order_direction")` when `order_by` is good and the direction is 0 or unknown.
- **Order of checks after the authorization:** the sort, then the query, then the cursor.
- **A bad query** gives `TenancyError::InvalidPagination`. `SearchUsers` returns this code today for both conditions.

---

### Task 1: The contract, the generated code and the code `invalid-sort`

**Files:**
- Create: `contracts/proto/paigasus/common/v1/list.proto`
- Modify: `contracts/proto/paigasus/common/v1/error.proto`, `contracts/proto/paigasus/iam/v1/iam.proto`
- Generated, committed: `rs/crates/libs/paigasus-proto/src/generated/paigasus/{common,iam}/v1/`, `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/{common,iam}/v1/__init__.py`, `ts/packages/paigasus-proto/src/generated/paigasus/{common/v1/error_pb.ts,common/v1/list_pb.ts,iam/v1/iam_pb.ts}`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS` and its tests), `APP/error.rs`, `GRPC/audit.rs`
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts`
- Test: `ts/packages/paigasus-sdk/tests/presentation.test.ts:13`, `ts/packages/paigasus-proto/src/error.test.ts:61`
- Test literals that the compiler names: the test modules of `GRPC/{audit,convert,dead_letters}.rs`, and `IAM/tests/{api_keys_grpc,grpc_audit,grpc_dead_letters,grpc_service_info,grpc_tenancy,grpc_tool_grants,grpc_users}.rs`

**Interfaces:**
- Produces: the proto names and numbers below, `ErrorReason::InvalidSort`, and `TenancyError::InvalidSort(&'static str)`.

- [ ] **Step 1: Write the failing tests**

In `rs/crates/libs/paigasus-proto/src/error.rs`, add `"invalid-sort"` to the "Shared" part of `EXPECTED_REASONS`, and this test:

```rust
#[test]
fn the_invalid_sort_reason_resolves_both_ways() {
    assert_eq!(ErrorReason::InvalidSort.as_wire_reason().as_deref(), Some("invalid-sort"));
    assert_eq!(ErrorReason::from_wire_reason("invalid-sort"), Some(ErrorReason::InvalidSort));
    assert_eq!(ErrorReason::InvalidSort as i32, 954);
}
```

In `APP/error.rs`, add `InvalidSort("order_by")` to the tables of `the_request_validation_codes_are_stable_and_all_validation` (code `invalid-sort`) and `the_request_validation_displays_carry_their_field_name`. In the two TypeScript tests, change `193` to `194`.

- [ ] **Step 2: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-proto )`
Expected: a compile error, "no variant … `InvalidSort`".

- [ ] **Step 3: Write the proto text**

`common/v1/list.proto`, package `paigasus.common.v1`, with the SPDX line:

```proto
// The direction of a list sort. One meaning for all list RPCs.
enum SortDirection {
  SORT_DIRECTION_UNSPECIFIED = 0;
  SORT_DIRECTION_ASC = 1;
  SORT_DIRECTION_DESC = 2;
}
```

`common/v1/error.proto`, after number 953:

```proto
  // "invalid-sort" — a list request names an unknown sort field or an unknown direction, or it sets
  // only one of the two sort fields. gRPC INVALID_ARGUMENT, HTTP 400.
  ERROR_REASON_INVALID_SORT = 954;
```

`iam/v1/iam.proto`: add `import "paigasus/common/v1/list.proto";`. Put each enum directly before the request message that uses it:

```proto
// The sort fields of ListOrganizations. UNSPECIFIED is the default sort: CREATED_AT ascending.
enum OrganizationSortField {
  ORGANIZATION_SORT_FIELD_UNSPECIFIED = 0;
  ORGANIZATION_SORT_FIELD_CREATED_AT = 1;
  // This value can change between two page requests. A reader can then miss a changed row or see it
  // two times.
  ORGANIZATION_SORT_FIELD_NAME = 2;
  // Can change between two page requests, as NAME.
  ORGANIZATION_SORT_FIELD_SLUG = 3;
}
```

The other enums have the same form. A field with the mark "changes" gets the comment about a changed row.

| Enum | Values from number 1 | Default sort in the comment |
|---|---|---|
| `TeamSortField` | `CREATED_AT`, `NAME` (changes), `SLUG` (changes) | `CREATED_AT` ascending |
| `ProjectSortField` | `CREATED_AT`, `NAME` (changes), `SLUG` (changes) | `CREATED_AT` ascending |
| `ServiceAccountSortField` | `CREATED_AT`, `NAME` (changes) | `CREATED_AT` ascending |
| `ApiKeySortField` | `CREATED_AT`, `EXPIRES_AT`, `LAST_USED_AT` (changes) | `CREATED_AT` ascending |
| `UserSortField` | `NAME` (changes), `EMAIL` (changes) | `NAME` ascending |
| `DeadLetterSortField` | `RECORDED`, `PARKED_AT` (changes: a replayed event can park again) | `RECORDED` descending |

`ApiKeySortField`: the comments of `EXPIRES_AT` and `LAST_USED_AT` say "A key without this time comes last in both directions." `DeadLetterSortField`: the comment of `RECORDED` says "The id of the event, which is its time order." The comment of `PARKED_AT` says "An event without a park time counts as the oldest."

The new fields:

| Message | `order_by` | `order_direction` | `query` |
|---|---|---|---|
| `ListOrganizationsRequest` | `OrganizationSortField` = 3 | 4 | 5, reads name and slug |
| `ListTeamsRequest` | `TeamSortField` = 4 | 5 | 6, reads name and slug |
| `ListProjectsRequest` | `ProjectSortField` = 4 | 5 | 6, reads name and slug |
| `ListServiceAccountsRequest` | `ServiceAccountSortField` = 4 | 5 | 6, reads name |
| `ListApiKeysRequest` | `ApiKeySortField` = 4 | 5 | none |
| `SearchUsersRequest` | `UserSortField` = 5 | 6 | exists as field 1 |
| `ListDeadLettersRequest` | `DeadLetterSortField` = 6 | 7 | none |

`order_direction` has the type `paigasus.common.v1.SortDirection`. Comments in each message:

```proto
  // order_by and order_direction are set together, or not at all. Not set: the default sort.
  // Another combination, or an unknown number, is INVALID_ARGUMENT "invalid-sort".
  // Text filter on <columns>: a substring match without case. Empty: no filter. At most 200
  // characters, no NUL.
```

`ListAuditEntriesResponse`:

```proto
  // The time window that the server applied. It can be shorter than the window of the request: the
  // server applies a default window, and it limits a long window. Not set: no limit on that side.
  google.protobuf.Timestamp effective_from = 3;
  google.protobuf.Timestamp effective_to = 4;
```

- [ ] **Step 4: Format, lint and generate**

Run from `$W`: `( cd contracts && buf format -w )`, then `moon run contracts:lint contracts:fmt`, then `moon run contracts:generate --force`.
Expected: exit 0. `git status --short` shows no deleted file. Never run bare `buf generate`: it deletes `google/rpc/error_details_pb.ts`. If a generated file is deleted, the plugin registry refused a request. Run the Moon task again.

- [ ] **Step 5: Make the workspace compile**

- `APP/error.rs`: `#[error("{0} is not a valid sort")] InvalidSort(&'static str)`, with code `invalid-sort`, class `Validation`, and `field()` that returns its text.
- `GRPC/audit.rs`: set `effective_from: None, effective_to: None`. Task 6 fills them.
- `presentation.ts`: `[ErrorReason.INVALID_SORT]: 'from-transport'`, as `INVALID_CURSOR`.
- Test literals: add `..Default::default()` to each request literal that the compiler names. Change no other part.

Until Tasks 2 to 5, the server ignores the new request fields. This state exists only inside this pull request.

- [ ] **Step 6: Run the tests and see them pass**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-proto )`, then the check of the Global Constraints, then from `$W`: `moon run paigasus-proto-ts:test paigasus-proto-ts:typecheck paigasus-sdk-ts:test paigasus-sdk-ts:typecheck ts:fmt`, `python3 ci/error-registry/check.py --self-test`, `python3 ci/error-registry/check.py --single-site`.
Then the breaking check: `( cd $W/contracts && buf breaking --against "$(git rev-parse --git-common-dir)#branch=main,subdir=contracts" )`. The Moon task `contracts:breaking` reads `../.git`, which is a file in a worktree.
Expected: exit 0 for each.

- [ ] **Step 7: Commit**

`feat(contracts): sort fields, text filter and audit window of the IAM lists (SMA-1134)`

---

### Task 2: The sort types, and organizations, teams and projects

**Files:**
- Create: `CORE/list_sort.rs`, `APP/list_args.rs`, `PG/list_order.rs`, `IAM/tests/list_sort_pg.rs`, `IAM/tests/grpc_list_sort.rs`
- Modify: `CORE/lib.rs`, `CORE/ports.rs:268,294,319`, `APP/mod.rs`, `APP/{organizations,teams,projects}.rs`, `APP/user_directory.rs` (`MAX_QUERY_CHARS` and its check move out), `APP/fakes.rs`, `PG/mod.rs`, `PG/pg_{organizations,teams,projects}.rs`, `GRPC/tenancy.rs`, `GRPC/convert.rs` (test only), `HTTP/{organizations,teams}.rs`
- Test, forced edits: `IAM/tests/tenancy_nodes.rs:287,293`

**Interfaces:**
- Consumes: the proto enums and `TenancyError::InvalidSort` of Task 1.
- Produces, in `CORE/list_sort.rs`, all `pub` and re-exported from `lib.rs`:

```rust
pub enum SortDirection { Asc, Desc }              // number(): 1, 2; from_number(i32) -> Option<Self>
pub struct Sort<F> { pub field: F, pub direction: SortDirection }
pub trait SortField: Copy + Eq + Sized {
    const DEFAULT: Sort<Self>;
    fn number(self) -> i32;
    fn from_number(number: i32) -> Option<Self>;  // 0 and an unknown number: None
}
impl<F: SortField> Default for Sort<F>            // F::DEFAULT
impl<F: SortField> Sort<F> { pub fn is_default(self) -> bool }
pub enum NodeSortField { CreatedAt, Name, Slug }  // organizations, teams and projects
pub enum ServiceAccountSortField { CreatedAt, Name }
pub enum ApiKeySortField { CreatedAt, ExpiresAt, LastUsedAt }
pub enum UserSortField { Name, Email }
pub enum DeadLetterSortField { Recorded, ParkedAt }   // DEFAULT is Recorded, Desc
pub struct ListQuery<F> { pub sort: Sort<F>, pub text: Option<String>, pub limit: u64, pub offset: u64 }
impl<F: SortField> ListQuery<F> { pub fn page(limit: u64, offset: u64) -> Self }  // default sort, no text
```

- Produces, the ports:

```rust
OrganizationRepository::list(&self, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Organization>>, RepositoryError>
TeamRepository::list_by_org(&self, org: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Team>>, RepositoryError>
ProjectRepository::list_by_team(&self, team: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Project>>, RepositoryError>
```

- Produces, in `APP/list_args.rs`:

```rust
/// The two sort numbers as the wire sends them. 0 means "not set".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SortRequest { pub field: i32, pub direction: i32 }
impl SortRequest { pub fn resolve<F: SortField>(self) -> Result<Sort<F>, TenancyError> }
/// The sort and the filter of an offset list, not checked yet.
#[derive(Debug, Clone, Default)]
pub struct ListArgs { pub order: SortRequest, pub query: String }
impl ListArgs { pub fn resolve<F: SortField>(&self, page: Page) -> Result<ListQuery<F>, TenancyError> }
/// Refuses a NUL, trims, refuses more than 200 characters. `None`: no filter.
pub fn resolve_query_text(raw: &str) -> Result<Option<String>, TenancyError>
```

- Produces, the services: `OrganizationService::list(&self, page: Page, args: &ListArgs)`, `TeamService::list_by_org(&self, org: Uuid, page: Page, args: &ListArgs)`, `ProjectService::list_by_team(&self, team: Uuid, page: Page, args: &ListArgs)`. The return types stay.
- Produces, in `PG/list_order.rs`, all `pub(crate)`: `sql_order(SortDirection) -> sea_orm::Order`; `folded(column: &'static str) -> Expr`, which is `lower(<column>) COLLATE "C"`; `text_filter(columns: &[&'static str], text: &str) -> Condition`.

- [ ] **Step 1: Write the failing unit tests**

`CORE/list_sort.rs`: `each_field_round_trips_through_its_number`. For each enum: `from_number(f.number()) == Some(f)`, `from_number(0) == None`, `from_number(99) == None`. It also asserts the five `DEFAULT` values of section 7.1.

`APP/list_args.rs`:

```rust
#[test]
fn the_effective_sort_follows_the_request() {
    let r = |field, direction| SortRequest { field, direction }.resolve::<NodeSortField>();
    assert_eq!(r(0, 0), Ok(Sort { field: NodeSortField::CreatedAt, direction: SortDirection::Asc }));
    assert_eq!(r(1, 1), r(0, 0), "an explicit default sort is the default sort");
    assert_eq!(r(2, 2), Ok(Sort { field: NodeSortField::Name, direction: SortDirection::Desc }));
    for (field, direction) in [(0, 1), (99, 1), (-1, 1), (0, 99)] {
        assert_eq!(r(field, direction), Err(TenancyError::InvalidSort("order_by")), "{field} {direction}");
    }
    for (field, direction) in [(2, 0), (2, 3), (2, -1)] {
        assert_eq!(r(field, direction), Err(TenancyError::InvalidSort("order_direction")), "{field} {direction}");
    }
}

#[test]
fn the_query_text_is_trimmed_and_limited() {
    assert_eq!(resolve_query_text(""), Ok(None));
    assert_eq!(resolve_query_text("   "), Ok(None));
    assert_eq!(resolve_query_text("  Ann "), Ok(Some("Ann".to_string())));
    assert_eq!(resolve_query_text(&"ä".repeat(200)), Ok(Some("ä".repeat(200))));
    assert_eq!(resolve_query_text(&"a".repeat(201)), Err(TenancyError::InvalidPagination));
    assert_eq!(resolve_query_text("a\0b"), Err(TenancyError::InvalidPagination));
}
```

`GRPC/convert.rs`: `the_core_sort_numbers_equal_the_proto_numbers`. It asserts `CoreField::X.number() == ProtoField::X as i32` for each value of the seven proto enums, and for the two directions.

- [ ] **Step 2: Write the failing Postgres test**

`IAM/tests/list_sort_pg.rs` uses `support::start_migrated_postgres()`. Each list gets one seed function that inserts through the entities, so the test sets `created_at`. The seed has six rows:

| id | name | slug | created_at |
|---|---|---|---|
| 1 | `beta` | `s-3` | T |
| 2 | `Beta` | `s-1` | T |
| 3 | `Ärger` | `s-2` | T + 1 µs |
| 4 | `zeta_1` | `s-5` | T + 2 µs |
| 5 | `100% sure` | `s-4` | T − 1 µs |
| 6 | `alpha` | `s-6` | T + 1 µs |

The expected id orders, ascending: `CREATED_AT` 5, 1, 2, 3, 6, 4. `NAME` 5, 6, 1, 2, 4, 3. `SLUG` 2, 3, 1, 5, 4, 6. The descending order is the exact reverse, because the tiebreak has the same direction.

Tests, one for each of the three lists: `organizations_sort_by_each_field_in_both_directions`, `teams_…`, `projects_…`. Each reads all pages with limit 2 and offsets 0, 2 and 4, joins them, and asserts the complete id list for the six sorts. The page boundary at offset 2 or 4 falls between equal values in at least one sort. The teams test and the projects test also seed one row below a different parent and assert that it never shows.

Tests for the filter, on the same seed: `the_query_matches_name_and_slug_without_case_and_literally`. `BETA` gives {1, 2}. `ärger` gives {3}. `%` gives {5}. `_` gives {4}. `S-6` gives {6}. `nothing` gives an empty list. `\` gives an empty list. It runs for the three lists.

- [ ] **Step 3: Write the failing gRPC test**

`IAM/tests/grpc_list_sort.rs` uses the pattern of `tests/grpc_tenancy.rs` (`AppState::new`, `spawn_tenancy_server`, `support::reason_of`):

- `a_bad_sort_or_query_is_invalid_argument`: a platform admin calls `ListOrganizations`, `ListTeams` and `ListProjects` with `(order_by, order_direction)` of (2, 0), (0, 1), (99, 1) and (2, 99). Each gives `Code::InvalidArgument` and the reason `invalid-sort`. A query of 201 characters and a query with a NUL give `invalid-pagination`.
- `a_denied_caller_gets_the_permission_error_for_a_bad_sort_or_query`: a provisioned caller without a grant sends the same bad values to the three RPCs. Each gives `Code::PermissionDenied` and the reason `forbidden`.
- `an_explicit_default_sort_equals_no_sort`: `ListOrganizations` with (1, 1) and with (0, 0) return equal messages.

- [ ] **Step 4: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-iam-core -p paigasus-iam --lib list_ )`
Expected: a compile error, because the types do not exist.

- [ ] **Step 5: Implement the core types, `list_args.rs` and `list_order.rs`**

`text_filter` makes a `Condition::any()` with one `Expr::cust_with_values(r#"lower(<column>) LIKE lower($1) ESCAPE '\'"#, [like_pattern(text)])` for each column. It uses `like_pattern` of `pg_user_directory.rs`. Column names are qualified constants, for example `"organization"."name"`. `UserDirectoryService::search` uses `resolve_query_text(query)?.unwrap_or_default()` in place of its own check.

- [ ] **Step 6: Implement the three repositories, the fakes, the services and the adapters**

- Postgres: `ORDER BY <sort expression> <direction>, id <direction>`. `CREATED_AT` uses the column. `NAME` and `SLUG` use `folded(...)`.
- Expose `#[doc(hidden)] pub fn list_statement(q: &ListQuery<NodeSortField>) -> Statement` in `pg_organizations.rs`, made with `QueryTrait::build(DbBackend::Postgres)` from the same query that `list` runs. Task 7 runs `EXPLAIN` on it. The precedent is `pg_role_grants::find_statement`.
- `APP/fakes.rs`: `InMemoryOrgs`, `FailingRenameOrgs`, `InMemoryTeams` and `InMemoryProjects` apply the text filter and the sort. They fold with `to_lowercase()`, compare bytes, and reverse the complete `(value, id)` key for `Desc`.
- The services call `args.resolve(page)?` and pass the result to the repository.
- `GRPC/tenancy.rs`: build `ListArgs` from the request. The call of the service stays after the authorization and after `to_page`.
- HTTP: pass `&ListArgs::default()`.

- [ ] **Step 7: Run the tests and see them pass**

Run: `--test list_sort_pg`, `--test grpc_list_sort`, `--test tenancy_nodes`, `--test grpc_tenancy` and `--test http_tenancy`, each as one Docker suite. Then the check of the Global Constraints.
Expected: PASS, and no skip.

- [ ] **Step 8: Commit**

`feat(rs): sort and filter organizations, teams and projects in IAM (SMA-1134)`

---

### Task 3: Service accounts and API keys

**Files:**
- Modify: `CORE/ports.rs:551,593`, `APP/{service_accounts,api_keys,authenticate_api_key}.rs`, `APP/fakes.rs`, `PG/pg_{service_accounts,api_keys}.rs`, `GRPC/service_accounts.rs:138,231`, `HTTP/{service_accounts,api_keys}.rs`
- Test: `IAM/tests/{list_sort_pg,grpc_list_sort}.rs`; forced edits in `IAM/tests/service_accounts.rs:262-279,375`

**Interfaces:**
- Consumes: `ListQuery`, `Sort`, `ServiceAccountSortField`, `ApiKeySortField`, `ListArgs`, `SortRequest`, `sql_order`, `folded`, `text_filter`.
- Produces:

```rust
ServiceAccountRepository::list_by_owner(&self, owner: &TenancyNodeRef, q: &ListQuery<ServiceAccountSortField>) -> Result<Vec<ServiceAccountRecord>, RepositoryError>
ApiKeyRepository::list_by_service_account(&self, sa: &PrincipalId, sort: Sort<ApiKeySortField>, limit: u64, offset: u64) -> Result<Vec<ApiKey>, RepositoryError>
ServiceAccountService::list(&self, actor: &Prn, owner: &TenancyNodeRef, page: Page, args: &ListArgs)
ApiKeyService::list(&self, actor: &Prn, sa_id: &PrincipalId, page: Page, order: SortRequest)
```

- [ ] **Step 1: Write the failing Postgres tests in `list_sort_pg.rs`**

- `service_accounts_sort_by_each_field_in_both_directions`: names are unique for each owner, but `lower(name)` is not. Use the six names and times of Task 2. Assert the `CREATED_AT` and `NAME` orders of Task 2 and their reverses, with limit 2. A row of a different owner never shows.
- `the_service_account_query_reads_the_name`: `BETA` gives two rows. `_` gives only `zeta_1`.
- `api_keys_sort_by_each_field_and_put_a_missing_time_last` (Review Focus 2): five keys of one account.

| id | created_at | expires_at | last_used_at |
|---|---|---|---|
| 1 | T | NULL | T |
| 2 | T | T + 1 µs | NULL |
| 3 | T + 1 µs | T | T + 1 µs |
| 4 | T + 2 µs | T | NULL |
| 5 | T + 3 µs | NULL | T |

Read all pages with limit 2. Expected ids:

| Sort | Ascending | Descending |
|---|---|---|
| `CREATED_AT` | 1, 2, 3, 4, 5 | 5, 4, 3, 2, 1 |
| `EXPIRES_AT` | 3, 4, 2, 1, 5 | 2, 4, 3, 5, 1 |
| `LAST_USED_AT` | 1, 5, 3, 2, 4 | 3, 5, 1, 4, 2 |

- [ ] **Step 2: Write the failing service and gRPC tests**

- `APP/service_accounts.rs`, `list_authorizes_before_it_checks_the_sort_and_the_query`: a denied actor with `SortRequest { field: 99, direction: 1 }` and with a query of 201 characters gets `Err(TenancyError::Forbidden)` in the form that the denied tests of the file use. An allowed actor gets `InvalidSort("order_by")` and `InvalidPagination`.
- `APP/api_keys.rs`, `list_authorizes_before_it_checks_the_sort`: the same for the sort.
- `grpc_list_sort.rs`: add `ListServiceAccounts` and `ListApiKeys` to the two error tests of Task 2. `ListApiKeys` has no query.

- [ ] **Step 3: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-iam --lib list_authorizes )`
Expected: a compile error, because `list` takes no sort.

- [ ] **Step 4: Implement**

- Postgres: the tiebreak of the service accounts is `principal_id`. The time columns of the API keys use `order_by_with_nulls(column, sql_order(d), NullOrdering::Last)` in both directions.
- The two services resolve the arguments after the authorization. `to_page` stays before it, as today.
- Doubles that take the new parameters: `InMemoryServiceAccounts` and `InMemoryApiKeys` (they implement each sort), `FailingArchiveServiceAccounts`, `FailingRevokeApiKeys`, `PanicIfCalledApiKeys`, `CountingAccounts`.
- HTTP passes `&ListArgs::default()` and `SortRequest::default()`.

- [ ] **Step 5: Run the tests and see them pass**

Run: `--test list_sort_pg`, `--test grpc_list_sort`, `--test service_accounts`, `--test api_keys_grpc`, `--test http_service_accounts`. Then the check of the Global Constraints.
Expected: PASS.

- [ ] **Step 6: Commit**

`feat(rs): sort service accounts and API keys, filter service accounts in IAM (SMA-1134)`

---

### Task 4: The cursor codec and the user directory

**Files:**
- Create: `APP/list_cursor.rs`, `IAM/tests/list_sort_plans_pg.rs`
- Modify: `CORE/ports.rs:192-248`, `APP/{mod,user_directory,fakes}.rs`, `PG/pg_user_directory.rs`, `GRPC/users.rs:231`, `rs/.config/nextest.toml`
- Test: `IAM/tests/{user_directory_pg,grpc_users}.rs`

**Interfaces:**
- Consumes: `Sort`, `UserSortField`, `SortRequest`, `resolve_query_text`.
- Produces, in `CORE/ports.rs`: `UserSortKey { pub value: String, pub prn: String }` (`name_key` becomes `value`, because it can hold an email), and `UserSearchQuery` with the new field `pub sort: Sort<UserSortField>`.
- Produces, in `APP/list_cursor.rs`:

```rust
pub(crate) struct SortedPosition { pub key: String, pub tiebreak: String }
/// The v2 format of section 6, rule 5.
pub(crate) fn encode_sorted<F: SortField>(sort: Sort<F>, key: &str, tiebreak: &str) -> String
/// Refuses each cursor whose `v`, `s` or `d` does not agree with `sort`, and a NUL in `k` or `i`.
pub(crate) fn decode_sorted<F: SortField>(sort: Sort<F>, raw: &str) -> Result<SortedPosition, TenancyError>
```

- Produces, in `APP/user_directory.rs`: `pub async fn search_sorted(&self, actor: &Prn, query: &str, scope_prn: &str, cursor: &str, limit: u32, order: SortRequest) -> Result<UserSearchPage, TenancyError>`. `search` keeps its signature and calls it with `SortRequest::default()`. HTTP and the existing unit tests keep `search`.
- Produces, in `PG/pg_user_directory.rs`: `#[doc(hidden)] pub fn search_statement(query: &UserSearchQuery) -> Statement`.

- [ ] **Step 1: Write the failing codec tests in `list_cursor.rs`**

```rust
const EMAIL_DESC: Sort<UserSortField> = Sort { field: UserSortField::Email, direction: SortDirection::Desc };

fn raw(json: &str) -> String { URL_SAFE_NO_PAD.encode(json) }

#[test]
fn a_sorted_cursor_has_the_documented_form_and_round_trips() {
    let c = encode_sorted(EMAIL_DESC, "a@x.io", "prn:1");
    let json: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(&c).unwrap()).unwrap();
    assert_eq!(json, serde_json::json!({"v": 2, "s": 2, "d": 2, "k": "a@x.io", "i": "prn:1"}));
    let p = decode_sorted(EMAIL_DESC, &c).unwrap();
    assert_eq!((p.key.as_str(), p.tiebreak.as_str()), ("a@x.io", "prn:1"));
}

#[test]
fn a_sorted_cursor_that_does_not_agree_is_refused() {
    for json in [
        r#"{"v":1,"s":2,"d":2,"k":"a","i":"b"}"#, r#"{"v":3,"s":2,"d":2,"k":"a","i":"b"}"#,
        r#"{"v":2,"s":1,"d":2,"k":"a","i":"b"}"#, r#"{"v":2,"s":99,"d":2,"k":"a","i":"b"}"#,
        r#"{"v":2,"s":2,"d":1,"k":"a","i":"b"}"#, r#"{"v":2,"s":2,"d":0,"k":"a","i":"b"}"#,
        r#"{"v":2,"s":2,"d":2,"k":"a\u0000","i":"b"}"#, r#"{"v":2,"s":2,"d":2,"k":"a","i":"b\u0000"}"#,
        r#"{"v":2,"s":2,"d":2,"k":5,"i":"b"}"#, r#"{"v":2,"s":2,"d":2,"k":"a"}"#,
        r#"{"n":"a","p":"b"}"#, "[]", "x",
    ] {
        assert!(matches!(decode_sorted(EMAIL_DESC, &raw(json)), Err(TenancyError::InvalidCursor("cursor"))), "{json}");
    }
    assert!(matches!(decode_sorted(EMAIL_DESC, "!!"), Err(TenancyError::InvalidCursor("cursor"))));
}
```

- [ ] **Step 2: Write the failing service tests in `user_directory.rs`** (with `InMemoryUserDirectory`)

- `each_cursor_format_belongs_to_its_effective_sort`. OLD is the cursor of a request with no sort. NEW is the cursor of `EMAIL` ascending.

| Cursor | Request sort | Result |
|---|---|---|
| OLD | none | the next page |
| OLD | (1, 1), the explicit default | the next page |
| OLD | (2, 1) | `InvalidCursor("cursor")` |
| NEW | (2, 1) | the next page |
| NEW | none, and (1, 1) | `InvalidCursor("cursor")` |
| NEW | (2, 2), and (1, 2) | `InvalidCursor("cursor")` |

  It also asserts that the cursor of (1, 1) equals OLD byte for byte.
- `search_authorizes_before_it_checks_the_sort_the_query_and_the_cursor`: a denied actor gets the permission error for a sort of (99, 1), for a query of 201 characters and for the cursor `!!`.
- `a_query_of_spaces_returns_each_user` (Review Focus 3).

- [ ] **Step 3: Write the failing Postgres tests in `user_directory_pg.rs`**

The existing tests get only forced edits: `sort: Sort::default()` in `q()`, and `key.value` for `key.name_key`.

- `each_user_sort_pages_without_gaps_or_repeats_in_both_directions`. Seed six users:

| n | email | display name |
|---|---|---|
| 1 | `b@x.io` | `Dora` |
| 2 | `B2@x.io` | `amy` |
| 3 | `a@x.io` | `Amy` |
| 4 | `Änna@x.io` | `Ärger` |
| 5 | `änna@x.io` | `bob` |
| 6 | `z@x.io` | `"q\u{201c}` followed by 2 000 × `ü` |

  Ascending `EMAIL`: 3, 2, 1, 6, 4, 5. The ASCII fold keeps `Ä` and `ä` different, and `b2` is before `b@` in byte order. Ascending `NAME`: 6, 2, 3, 5, 1, 4. The descending order is the reverse. Read with limit 1 and with limit 4, and make each `after` from the key of the last row. The joined pages equal the expected list (Review Focus 4 and 5).
- `the_email_sort_keeps_the_scope_and_the_query`: `EMAIL` descending with an organization scope and the text `x.io` returns only the members of that scope, in order.

In `APP/user_directory.rs`, add `the_fake_and_the_email_sort_fold_only_ascii`. It uses users 4 and 5, and asserts 4 before 5 for `EMAIL` ascending with limit 1 over two pages through the real codec. It also pages over user 6 with `NAME` descending.

- [ ] **Step 4: Write the failing plan test in `list_sort_plans_pg.rs`**

The module comment says what the file measures. Use `support::start_own_migrated_postgres()`. Add an override to `rs/.config/nextest.toml` for `package(=paigasus-iam) and binary(list_sort_plans_pg)` with `retries = 0`. Put it directly after the override of `authz_role_grant_query_plan`, because the first match wins.

`the_email_sort_reads_its_index`: insert 10 000 principals and users with `generate_series`, run `ANALYZE`, and run `EXPLAIN` on `search_statement` for `EMAIL` ascending, no text, no scope, limit 50. Assert `plan.contains("ix_user_email_lower")`. Do the same for `EMAIL` descending, and for a second page.
If the planner selects a sequential scan, do not change the SQL to make the test pass. Record both plans in the comment of the test. Then run the `EXPLAIN` in a transaction with `SET LOCAL enable_seqscan = off` and `SET LOCAL enable_hashjoin = off`, which proves that the SQL can use the index. Name this result in the task report.

- [ ] **Step 5: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-iam --lib -E 'test(list_cursor) or test(user_directory)' )`
Expected: a compile error.

- [ ] **Step 6: Implement**

- Two fixed sort expressions: `lower(u.display_name) COLLATE "C"` and `lower(u.email COLLATE "C")`. The second has no outer `COLLATE`, so that it is the index expression. The `SELECT` returns the expression as `sort_key`. The keyset compares `(expression, p.prn COLLATE "C")` with `($2::text, $3::text)`, `>` for ascending and `<` for descending. Both `ORDER BY` parts have the same direction.
- Default sort: the existing `encode_cursor` and `decode_cursor`. Each other sort: `encode_sorted` and `decode_sorted`, with `value` as `k` and the stored `p.prn` as `i`. Do not build the PRN again with `canonical()`.
- `InMemoryUserDirectory`: `to_lowercase()` for `NAME`, `to_ascii_lowercase()` for `EMAIL`. The text filter stays as it is.
- `GRPC/users.rs` calls `search_sorted`.

- [ ] **Step 7: Write the gRPC test, then run all**

In `grpc_users.rs`: `search_users_sorts_by_email_and_pages_with_a_sorted_cursor`. A platform admin reads `EMAIL` descending with limit 1 until `next_cursor` is empty, and gets each email one time in descending order. An OLD cursor with `EMAIL` gives the reason `invalid-cursor`. A sort of (2, 0) gives `invalid-sort`.

Run: `--test user_directory_pg`, `--test grpc_users`, `--test http_users`, `--test list_sort_plans_pg`. Then the check of the Global Constraints.
Expected: PASS.

- [ ] **Step 8: Commit**

`feat(rs): sort the IAM user directory by name or email, with a sorted cursor (SMA-1134)`

---

### Task 5: Dead letters

**Files:**
- Modify: `CORE/{dead_letter,lib}.rs`, `APP/{dead_letters,list_cursor,fakes}.rs`, `PG/pg_dead_letters.rs`, `GRPC/dead_letters.rs`, `GRPC/convert.rs` (test table), `HTTP/dead_letters.rs`
- Test: `IAM/tests/{dead_letters_pg,grpc_dead_letters}.rs`

**Interfaces:**
- Consumes: `encode_sorted`, `decode_sorted`, `SortRequest`, `DeadLetterSortField`.
- Produces, in `CORE/dead_letter.rs`:

```rust
/// The last row of the page before. `parked_at: None` counts as the epoch, as in the sort.
pub struct DeadLetterPosition { pub id: Uuid, pub parked_at: Option<DateTime<Utc>> }
// DeadLetterFilter: `cursor: Option<DeadLetterPosition>`, and the new field `sort: Sort<DeadLetterSortField>`
```

- Produces, in `APP/list_cursor.rs`:

```rust
/// The bare uuid cursor of today. Empty: `None`.
pub(crate) fn decode_uuid(raw: &str) -> Result<Option<Uuid>, TenancyError>
/// The decimal text of the epoch microseconds, in the range of Postgres and up to the year 9999.
pub(crate) fn decode_micros(raw: &str) -> Result<DateTime<Utc>, TenancyError>
```

- Produces, in `APP/dead_letters.rs`:

```rust
pub struct DeadLetterPage { pub entries: Vec<DeadLetterEntry>, pub next_cursor: Option<String> }
/// Authorizes, then checks the sort and the cursor. It sets `sort` and `cursor` of `filter`.
pub async fn list_page(&self, actor: &Prn, filter: DeadLetterFilter, order: SortRequest, cursor: &str) -> Result<DeadLetterPage, TenancyError>
```

  `list` stays for HTTP.
- Produces, in `PG/pg_dead_letters.rs`: `#[doc(hidden)] pub fn list_statement(f: &DeadLetterFilter) -> Statement`.

- [ ] **Step 1: Write the failing unit tests**

`list_cursor.rs`, `a_time_out_of_range_is_refused`. The range is the range of `paigasus-agent-host/src/application/operator/cursor.rs`: −210 866 803 200 000 000 to 253 402 300 799 999 999. The two limits, 0 and −5 are accepted. One below, one above, `i64::MIN`, `i64::MAX`, `9223372036854775808`, `1.5`, `x` and the empty text give `InvalidCursor("cursor")`.

`APP/dead_letters.rs`:
- `list_page_authorizes_before_it_checks_the_sort_and_the_cursor`: a denied actor gets the permission error for the sort (99, 1) and for the cursor `nope`. An allowed actor gets `InvalidSort("order_by")` and `InvalidCursor("cursor")`.
- `each_dead_letter_cursor_belongs_to_its_effective_sort`: a full page of the default sort, and of the explicit default (1, 2), gives the bare uuid of its last row. That cursor with `PARKED_AT` or with `RECORDED` ascending is refused. A sorted cursor with the default sort is refused. A sorted cursor with a bad uuid in `i` is refused. A `RECORDED` ascending cursor whose `k` differs from `i` is refused.
- `a_short_page_has_no_next_cursor`: limit 2 and one row gives `None`.

- [ ] **Step 2: Write the failing Postgres tests in `dead_letters_pg.rs`**

Existing tests get only forced edits: `sort: Sort::default()` in `filter()`, and `DeadLetterPosition { id, parked_at: None }` for a cursor.

`dead_letters_sort_by_each_field_in_both_directions` (Review Focus 1). Seed five parked rows with exact times:

| id | parked_at |
|---|---|
| 1 | T |
| 2 | NULL |
| 3 | T + 1 µs |
| 4 | T |
| 5 | NULL |

`PARKED_AT` ascending: 2, 5, 1, 4, 3. `RECORDED` ascending: 1, 2, 3, 4, 5. The descending order is the reverse. Read with limit 1 and with limit 2, with the position of the last row as the cursor. With `parked_from` = T, the two NULL rows do not show, in both directions.

- [ ] **Step 3: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-iam --lib dead_letter )`
Expected: a compile error.

- [ ] **Step 4: Implement**

- Sort expression: `COALESCE("event_outbox"."parked_at", 'epoch'::timestamptz)`. Keyset: `(expression, id) > ($1::timestamptz, $2::uuid)`, and `<` for descending. `RECORDED` uses the id only. The filters stay on the column `parked_at`.
- Cursor values: `PARKED_AT` has `k` = `timestamp_micros()` of `parked_at`, or `0` for `None`, and `i` = the id. `RECORDED` ascending has `k` = `i` = the id.
- The rule for the next cursor stays: only a full page (`entries.len() == capped_limit()`) has one.
- `GRPC/dead_letters.rs`: `to_filter` no longer reads the cursor. The handler calls `list_page`. The timestamp parse stays in `to_filter`.
- `HTTP/dead_letters.rs`: `to_filter` keeps its cursor parse and makes a `DeadLetterPosition` with `parked_at: None` and the default sort. Its test asserts `f.cursor.map(|c| c.id)`.
- `FakeDeadLetters` implements the sort, the keyset and the limit. `FailingDeadLetters` takes the new filter type.
- `GRPC/dead_letters.rs` tests: remove `to_filter_rejects_a_malformed_cursor` (the new service test covers it), and remove the cursor assertion from the two tests that "Deviations" names. In `GRPC/convert.rs`, the row "dead-letter cursor" compares the HTTP error with `list_cursor::decode_uuid("not-a-uuid")`.

- [ ] **Step 5: Write the gRPC tests, then run all**

`grpc_dead_letters.rs`:
- `a_denied_caller_gets_the_permission_error_for_a_bad_cursor_or_sort`: the cursor `nope` and the sort (99, 1) give `Code::PermissionDenied`.
- `list_dead_letters_sorts_by_park_time_and_pages`: a platform admin reads three rows with `PARKED_AT` ascending and limit 1. It gets each id one time. The page after the last full page is empty and has no cursor. The cursor of page 1 with the opposite direction gives the reason `invalid-cursor`.

Run: `--test dead_letters_pg`, `--test grpc_dead_letters`, `--test http_dead_letters`. Then the check of the Global Constraints.
Expected: PASS.

- [ ] **Step 6: Commit**

`feat(rs): sort the IAM dead letters by record order or park time (SMA-1134)`

---

### Task 6: The audit window and the audit cursor

**Files:**
- Modify: `CORE/{audit,ports,lib}.rs`, `APP/{audit,fakes}.rs`, `PG/pg_audit_log.rs`, `GRPC/audit.rs`, `GRPC/convert.rs` (test table), `HTTP/audit.rs`, `IAM/src/adapters/authz/denial_audit.rs:287,330`
- Test: `IAM/tests/{audit_log_pg,grpc_audit}.rs`; forced edits in `IAM/tests/{authz_bootstrap,user_identities_pg}.rs`, and in each other caller of `AuditLog::query` that the compiler names

**Interfaces:**
- Consumes: `list_cursor::decode_uuid`.
- Produces, in `CORE/audit.rs`:

```rust
/// One page, and the time window that the store applied. `None`: no limit on that side.
pub struct AuditPage { pub entries: Vec<AuditEntry>, pub effective_from: Option<DateTime<Utc>>, pub effective_to: Option<DateTime<Utc>> }
AuditLog::query(&self, f: &AuditFilter) -> Result<AuditPage, RepositoryError>
```

- Produces, in `APP/audit.rs`: `list(&self, actor: &Prn, filter: AuditFilter) -> Result<AuditPage, TenancyError>` for HTTP, and `list_from(&self, actor: &Prn, filter: AuditFilter, cursor: &str) -> Result<AuditPage, TenancyError>` for gRPC. `list_from` authorizes, then decodes the cursor into `filter.cursor`, then queries.

- [ ] **Step 1: Write the failing tests**

`APP/audit.rs`, `list_from_authorizes_before_it_checks_the_cursor`: a denied actor with the cursor `nope` gets the permission error. An allowed actor gets `InvalidCursor("cursor")`. An allowed actor with a uuid sends that uuid to the store.

`audit_log_pg.rs`, `query_reports_the_window_that_it_applied`, with `with_query_window(30, 366)`. "now" is between the two times that the test reads before and after the call.

| `from` | `to` | `effective_from` | `effective_to` |
|---|---|---|---|
| none | none | `effective_to` − 30 days | now |
| none | T | T − 366 days | T |
| T − 400 days | T | T − 366 days | T |
| T − 10 days | T | T − 10 days | T |
| now − 400 days | none | `effective_to` − 366 days | now |

A `PgAuditLog::new(db)` without a window, and a request without bounds, reports `None` and `None`.

`grpc_audit.rs`:
- `the_response_holds_the_effective_window`: with the test configuration (90 and 366 days), a request without bounds returns both fields, and their difference is exactly 90 days.
- `a_denied_caller_gets_the_permission_error_for_a_bad_cursor`: `Code::PermissionDenied`.

- [ ] **Step 2: Run them and see them fail**

Run: `( cd $W/rs && cargo nextest run --locked -p paigasus-iam --lib audit )`
Expected: a compile error.

- [ ] **Step 3: Implement**

- `PgAuditLog::query` returns the `eff_from` and `eff_to` that it computes today. The window rules do not change.
- `GRPC/audit.rs`: `to_filter` no longer reads the cursor. The handler calls `list_from` and fills the two response fields with `convert::ts`. The outcome parse and the timestamp parse stay in `to_filter`.
- `HTTP/audit.rs` uses `.entries`. Its `to_filter`, its order of checks and its response do not change.
- Doubles: `FakeAuditLog` (two), `FailingRecord`, `FailingAuditLog`, `CapturingAuditLog`, `HangingAuditLog` and `FailingAudit`. Each returns `AuditPage` with the bounds of the filter.
- `GRPC/audit.rs` tests: remove `to_filter_rejects_a_malformed_cursor`. Rename `to_filter_parses_a_present_outcome_and_cursor` to `to_filter_parses_a_present_outcome` and keep its outcome assertion. In `GRPC/convert.rs`, the row "audit cursor" compares the HTTP error with `list_cursor::decode_uuid("not-a-uuid")`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `--test audit_log_pg`, `--test audit_log_partition_pg`, `--test grpc_audit`, `--test http_audit`, `--test user_identities_pg`, `--test authz_bootstrap`. Then the check of the Global Constraints.
Expected: PASS.

- [ ] **Step 5: Commit**

`feat(rs): report the effective time window of the IAM audit list (SMA-1134)`

---

### Task 7: Measure the two sorts without an index

**Files:**
- Modify: `IAM/tests/list_sort_plans_pg.rs`
- Only if a measurement needs it: create `PG/migration/m0028_list_sort_indexes.rs`, modify `PG/migration/mod.rs`

**Interfaces:**
- Consumes: `pg_organizations::list_statement`, `pg_dead_letters::list_statement`.

**The decision rule.** For each case, run `EXPLAIN (ANALYZE, BUFFERS)` five times and take the median of "Execution Time". Add an index for a list only if a median of that list is more than 50 ms. A sequential scan or a sort in the plan is not a reason alone. The spec gives no number, so this plan sets it.

- [ ] **Step 1: Write the two measurements**

Both are `#[ignore = "a measurement, not a check; see the module comment"]`, as in `tests/scope_routes_load_time.rs`. They print each plan and each median. They use `start_own_migrated_postgres()` and `ANALYZE`.

- `measure_list_organizations_at_10_000_rows`: 10 000 organizations with different names. Cases: each sort field, both directions, limit 200, offsets 0 and 9 800, without a query. Then `NAME` ascending at offset 0 with a query that matches one row.
- `measure_the_parked_at_sort_at_10_000_rows`: 10 000 parked rows, 1 000 of them with a NULL `parked_at`, and 50 000 rows that are not parked. Cases: both directions, limit 200, the first page and a page after a position in the middle.

- [ ] **Step 2: Run them**

Run: `( cd $W/rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --release --locked -p paigasus-iam --test list_sort_plans_pg --run-ignored only --no-capture )`
Expected: PASS, with a plan and a median for each case.

- [ ] **Step 3: Record the result and apply the rule**

Write the medians, the date and the decision into the module comment of `list_sort_plans_pg.rs`, and into the task report.

If a list is over the limit, add only the index that its slow case needs. Use the form of `m0025_model_grant_grantee_idx.rs`, with `SET LOCAL lock_timeout = '5s'` and a `down`:

```sql
CREATE INDEX ix_event_outbox_parked_at ON event_outbox ((COALESCE(parked_at, 'epoch'::timestamptz)), id) WHERE parked = true;
CREATE INDEX ix_organization_name_lower ON organization ((lower(name) COLLATE "C"), id);
CREATE INDEX ix_organization_slug_lower ON organization ((lower(slug) COLLATE "C"), id);
CREATE INDEX ix_organization_created_at ON organization (created_at, id);
```

Then add a test that is not ignored and that asserts the index name in the plan, and measure again.

- [ ] **Step 4: Run the check of the Global Constraints, then commit**

`test(rs): measure the sorts of the organization and dead-letter lists (SMA-1134)`. With an index, use `perf(rs): …` and name the index.

---

### Task 8: The full gate graph

**Files:** none, except a fix that a gate asks for.

- [ ] **Step 1: See that the generated code is current**

Run: `moon run contracts:generate --force`, then `git status --short`.
Expected: no output from `git status`. The codegen-drift check of `ci.yml` is not a Moon task, so the graph below does not run it.

- [ ] **Step 2: Run the graph with system bash 3.2**

Make a folder in the scratchpad that holds only a link `bash` to `/bin/bash`, and put it first in `PATH`. Do not put `/bin` first.

The command is the one between the `ci-targets` markers of the root `CLAUDE.md`. Read it there and compare before you run it.

```bash
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :sandbox-e2e :test-e2e \
  --base origin/main --include-relations
```

Expected: only the gates of Step 3 and `contracts:breaking` can fail for a reason of this Mac. For each other failure, copy `.moon/cache/ciReport.json` and the state folder of the task first. Then follow "Diagnosing an unattributed `moon ci` failure" in the root `CLAUDE.md`.

- [ ] **Step 3: Run the gates that need a different bash**

- With `/opt/homebrew/bin/bash`: `ci/ruff/run.sh`, `ci/next-public/run.sh` and `ci/version-lockstep/run.sh`, each three times: with `--self-test`, with `--negative-control` and with no argument. `ci/publish-metadata/run.sh` two times: with `--negative-control` and with no argument. `ops/nats/check-subjects.sh` one time.
- The second half of `repo:nats-permissions`: `( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats )`.
- With `/bin/bash`: `ci/affected-graph/run.sh`, if Step 2 did not pass it.
- With `/opt/homebrew/bin/bash`: `ci/actionlint/run.sh`. It gives a verdict only when its preflight reports a pipe of 8 192 bytes or more. If it exits with 2 and the word `small`, there is no local verdict. Write this in the report.
- `contracts:breaking`: run the command of Task 1, Step 6.

Expected: exit 0 for each, or a named limit of the host.

- [ ] **Step 4: Run the complete Rust workspace with Docker required**

Run: `( cd $W/rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --workspace --locked )`
Expected: PASS, no skip.

- [ ] **Step 5: Commit a fix, if a gate asked for one**

Use the scope of the changed workspace. Do not push. The coordinator does the push.

---

## Deviations and open points

**Where the code and the spec do not agree**

1. **"The current tests stay unchanged" (section 12) conflicts with rule 5.2.13.** Some gRPC unit tests assert that the parse before the authorization refuses a bad cursor. The plan moves that parse, so these tests change:
   - `grpc/audit.rs`: `to_filter_rejects_a_malformed_cursor`, `to_filter_parses_a_present_outcome_and_cursor`.
   - `grpc/dead_letters.rs`: `to_filter_rejects_a_malformed_cursor`, `to_filter_forwards_present_filters_with_their_exact_values`, `to_filter_treats_empty_wire_fields_as_unfiltered`.
   - `grpc/convert.rs`, `http_and_grpc_agree_on_the_reason_for_the_same_failure`: the rows "audit cursor" and "dead-letter cursor".
   - Tests at the service level replace the removed assertions.
2. **The HTTP audit and dead-letter routes parse the cursor before the authorization too.** Rule 5.2.13 names "the audit list and the dead-letter list" without a transport. The spec also says that the HTTP lists do not change. The plan moves only gRPC. An HTTP caller without permission still gets 400 for a bad cursor.
3. **Changed ports force edits in existing tests** that call a repository by position or build a filter literal. `UserSortKey.name_key` becomes `value`. The assertions stay.
4. **`limit`, `offset`, the audit outcome and the timestamps are still checked before the authorization** where they are today. Rule 5.2.13 names only the sort, the query and the cursor.
5. **`ListOrganizations` has an authorization check only when `enforce_tenancy` is true.** This is the behaviour of today, and it does not change.
6. **`PARKED_AT` can change between two pages**, because a replayed event can park again. Rule 5.2.10 gives only examples of such columns. The proto comment names it.
7. **A NULL `parked_at` is rarer than section 7.2 says.** Migration `m0009` fills the column for the rows that were parked at that time, and the relay always sets it. The column still permits NULL, so the plan keeps the `COALESCE` and its tests, as the spec decides.

**Decisions that the spec leaves open**

8. **`invalid-sort` is number 954, in the shared range.** `invalid-cursor` has number 35 in the IAM range, although the agent host emits it too. The plan follows the written range rule of `error.proto`.
9. **A `RECORDED` ascending cursor** has the row id in both `k` and `i`. The spec does not say what `k` holds when the sort value is the row id.
10. **The index limit is 50 ms**, the median of five runs on this Mac. The spec says "only if the plan needs it" and gives no number. Sven can set a different number before Task 7.
11. **The effective audit window moves between pages.** Without a `to`, the server uses the current time for each request. So `effective_from` and `effective_to` differ a little from page to page. This is the window behaviour of today, now visible. Pull request 1c must not expect equal values.
12. **`@paigasus/proto` does not export `SortDirection` from its root barrel yet.** Pull request 1a changes no console, so nothing needs it. The first console pull request (1c or 1d) must add the export.

**Not measured**

13. **The planner's choice for the `EMAIL` sort is not known.** Task 4 has a fallback if the planner does not select `ix_user_email_lower`.
14. **No command of this plan ran during planning.** The expected results come from reading the code.
15. **The ADR of section 13 is a condition for Task 1.** This plan does not write it.
