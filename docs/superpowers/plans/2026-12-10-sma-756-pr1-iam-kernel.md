# MCP gateway phase 1, PR 1 (IAM and kernel) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give IAM an MCP server registry for each org, with its RPCs, actions, role, audit, event and delivery to the gateway. Move the tool name grammar into the kernel with a wider grammar for MCP names. Add the required Cedar context field `context.request.key`.

**Architecture:** The name grammar and `parse_qualified` move from `paigasus-iam-core` into `paigasus_kernel::tool_policy::name`, so IAM and the gateway use one parser (ADR-0005). The registry is a new IAM table `mcp_server` behind three new `ToolPolicyService` RPCs and their HTTP routes. `GetCompiledToolPolicies` carries the enabled servers in a new field 4. A registry change writes an audit entry and an outbox event `iam.policy.mcp_servers.changed`. `RequestInfo` gets a required `key`, the IAM Cedar schema goes to revision 3, and the gateway's two production call sites fill the key.

**Tech Stack:** Rust 2024 / 1.95, cedar-policy 4.14, SeaORM migrations, tonic + prost via buf, axum, `url` 2 (already an IAM dependency), testcontainers Postgres and NATS.

**Spec:** `docs/superpowers/specs/2026-12-10-sma-756-mcp-gateway-design.md` (revision 4, approved at Gate 1). This plan is spec § 7 item 1. Every § x.y below refers to the spec.

## Open items resolved (spec § 8)

| Item | Answer | Evidence |
|---|---|---|
| Tool-name grammar (§ 5.1.3) | `^[A-Za-z0-9_.-]{1,128}$`. The MCP text is SHOULD-level ("Tool names SHOULD be between 1 and 128 characters"; allowed: A-Z, a-z, 0-9, `_`, `-`, `.`). Case-sensitive (SHOULD). | `modelcontextprotocol/modelcontextprotocol` `docs/specification/2025-11-25/server/tools.mdx` lines 217-228 (SEP-986) |
| O3 | `decide` does **not** validate the context against a schema. It builds the context with `Context::from_pairs` (`paigasus-kernel/src/tool_policy/decide.rs:~176`) and calls `Request::new(principal, action, resource, context, None)` (`decide.rs:194`). A policy that reads an absent attribute gets an evaluation error. An errored forbid denies, an errored permit is not satisfied (`decide.rs:~236`). So no state exists where **every** tenant errors. The risk is only for a tenant whose policy reads `context.request.key`. **Deploy order: the gateway of this PR first, then IAM.** A new gateway with an old IAM sends a key that no policy reads. A new IAM with an old gateway accepts policies on the key that the old gateway cannot satisfy. | code reading, this worktree |

## Spec conflicts (for the coordinator to raise with the owner)

| Id | Spec text | Finding | Recommended fix |
|---|---|---|---|
| C1 | § 5.1.2: "The subject goes in the IAM publish list in `ops/nats/subjects.env`" | The IAM publisher already has `PUBLISHER_PUB=("iam.>" …)` (`ops/nats/subjects.env:28-33`), and the gateway subscribes to `iam.policy.>` (`:52-56`). SMA-775 added three `iam.policy.*` events with no `subjects.env` change (`ops/nats/permissions.md:93-95`: "`subjects.env` does not change"). An edit would add nothing. | No `subjects.env` edit. Task 10 adds the subject to `ops/nats/permissions.md` and adds a `nats_permissions` test that the gateway identity receives it. `repo:nats-permissions` must still pass. |
| C2 | § 5.6 names only the two production call sites of `RequestInfo::new` | The decision trace line hardcodes `request: { scope, ingress, model }` (`paigasus-gateway-core/src/decision_log/trace.rs:137-139`). With `key` required in schema revision 3, a `dogwood replay` of a policy that reads `context.request.key` errors on every trace line. | Task 3 adds `key` to the trace line from the record's existing `api_key_id` (proto field 6). Additive, no proto change. |

## Plan decisions

| Id | Decision | Where |
|---|---|---|
| P-1 | The kernel grammar enum is `NameGrammar { Catalog, Mcp }`. The kernel does not know `ToolSource`. IAM maps `ToolSource::Mcp` to `NameGrammar::Mcp` and every other source to `Catalog` with `pub fn grammar_of(source: ToolSource) -> NameGrammar` in `paigasus-iam-core/src/tool_policy/name.rs`. | Task 1 |
| P-2 | `PutTool` (manual source) keeps the catalog grammar. A manual entry for an MCP tool with a dotted name is not possible in phase 1; the tenant imports it. | Task 1 |
| P-3 | `ImportTools` with the MCP format puts an out-of-grammar name in `skipped` with `type = "invalid_name"`. A missing or non-string `name` stays a refusal (`tool-catalog-invalid`), as today. | Task 2 |
| P-4 | The audit detail and every log line show `scheme://host[:port]`, made from the parsed `url::Url`. For a URL that passed § 5.1.1 (no user info) this is exactly the `redact_url` rule of `paigasus-agent-host-core/src/outbox/address.rs:91`. A test pins the equality on fixtures. IAM does not depend on the agent host crate. | Task 8 |
| P-5 | `PutMcpServer` is an upsert by `label_key`. A put whose `label` differs from the stored `label` only in case is refused with `mcp-server-duplicate-label` (409). Rename is delete and put. | Task 8 |
| P-6 | `DeleteMcpServer` of an absent label succeeds with `deleted = false`, writes no audit entry and no event. IAM cannot use the gateway-range reason `mcp-server-not-found`. | Task 8 |
| P-7 | The registry RPCs are gated by the existing capability `iam.tool.policies` (`[tool_policies] enabled`), as every other `ToolPolicyService` RPC. They also get HTTP routes, because every `ToolPolicyService` RPC has one (`paigasus-iam/src/adapters/http/tool_policies.rs:49-63`). | Task 9 |
| P-8 | `GetCompiledToolPoliciesResponse.mcp_servers` reuses the `McpServer` message and holds only enabled servers. | Task 9 |
| P-9 | New IAM error reasons 66-69: `mcp-server-label-invalid` (400), `mcp-server-url-invalid` (400), `mcp-server-limit-exceeded` (409), `mcp-server-duplicate-label` (409). | Task 6 |

## Global Constraints

- PR 1's title, body and every commit message must not contain the text `SMA-756` (Linear would close the issue). Use no issue key at all in PR 1 commits. Refer to the work as "the MCP gateway".
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0` (`#` for TOML, YAML, shell).
- Rust edition 2024, rust-version 1.95 through `edition.workspace` / `rust-version.workspace`.
- `warnings = "deny"`: every new item is used by production code or by a test in the same task. No `#[allow(dead_code)]`.
- `rustfmt.toml` `max_width = 200`. Run `cargo fmt` in `rs/` after each Rust edit.
- Prefix every shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run cargo from `rs/`.
- Per task: `cd rs && cargo clippy --workspace --all-targets -- -D warnings` and the task's `cargo nextest run` must pass.
- A `.proto` edit is followed by `buf format -w` and `moon run contracts:generate --force` in the same task; commit the generated Rust, Python and TS output with it.
- Commits: conventional with a scope (`feat(rs)`, `feat(contracts)`, `test(rs)`, `docs(repo)`, `docs(ops)`). Commit with `git commit -m "<subject>" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"`. No body line starts with `#NNN` or `word:`.
- `git add` only the files in the task's **Files** block, the generated output it names, and `rs/Cargo.lock` if the task changed it. No `--no-verify`, no `--amend`, no `git reset`, no bare `git stash`. Do not hand-edit `.github/CODEOWNERS`.
- Do not install host software. Use `docker run ubuntu:24.04` for a Linux-only check.
- Label grammar `^[A-Za-z0-9_-]{1,64}$`; `label_key` is `name_key(label)`.
- URL: scheme `https` or `http`; a host; no user info, no query, no fragment; at most 2048 bytes. IAM checks no address.
- At most 50 servers for each org: `[tool_policies] max_mcp_servers = 50` (env `IAM_TOOL_POLICIES__MAX_MCP_SERVERS`).
- MCP tool-name part grammar `^[A-Za-z0-9_.-]{1,128}$` for `source = 'mcp'`; every other source and every namespace keep `^[A-Za-z0-9_-]{1,64}$`. A qualified name splits at the first dot.
- Migration `m0020_mcp_server`. Event wire name `iam.policy.mcp_servers.changed`. Actions `InvokeMcpTool` (write), `ManageMcpServers` (write), `ReadMcpServers` (read). Role key `mcp_user`, scope kinds organization, team, project. `STARTER_POLICY_REVISION = 12`. `TOOL_SCHEMA_REVISION = 3`.
- `mcp_user` holds only `InvokeMcpTool`. `gateway_user` does not get it. `ManageMcpServers` and `ReadMcpServers` go to the org admin role only (`ORG_ADMIN_ACTIONS`), not to `ORG_MEMBER_ACTIONS`. `platform_admin` gets every action through its template (`roles.rs:410`).
- Bash on the development Mac: run `repo:affected-smoke` with `/bin/bash` 3.2, `ops/nats/check-subjects.sh` with `/opt/homebrew/bin/bash` (root `CLAUDE.md`).

## Review Focus

1. **An MCP name with a leading, trailing or double dot** (`.x`, `x.`, `a..b`) inside the wider grammar. The grammar allows dots, so `github.` + `a..b` must parse to the action `github.a..b` and `github..x` must not be mistaken for an empty namespace. Test: Task 1 `mcp_names_with_odd_dots_keep_their_text`.
2. **A namespace-only qualified name** `github.` or `.list` for a catalog entry. Expect `NameError::Grammar` for the empty part in both grammars. Test: Task 1 `an_empty_part_is_a_grammar_error`.
3. **A URL whose host is an IPv6 literal with a zone id, or an `http` URL with a port and a trailing `?`** (`http://h:8080/mcp?`). An empty query is still a query. Expect `mcp-server-url-invalid` for the `?` and for a zone id; accept `https://[2001:db8::1]:8443/mcp`. Test: Task 8 `url_rules_cover_empty_query_and_ipv6`.
4. **A key id that contains a quote or backslash in the trace line.** The trace text must escape it like `scope`. Test: Task 3 `the_trace_line_escapes_the_key`.
5. **A role reconcile on an IAM that already has twelve system roles.** Boot must add `mcp_user` without touching existing grants of `gateway_user`, and an existing `gateway_user` grant must not allow `InvokeMcpTool`. Test: Task 5 `gateway_user_does_not_allow_invoke_mcp_tool` and Task 9 `mcp_user_at_a_team_allows_invoke_mcp_tool_on_that_team`.

---

### Task 0: Provision the worktree and take the baseline

**Files:** none.

- [ ] **Step 1: Provision.** In the worktree: `proto install`, `pnpm -C ts install`, `( cd py && bash ../ci/python-env/run.sh run py true )`, `( cd rs && cargo fetch )`.
- [ ] **Step 2: Baseline.** `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy -p paigasus-iam-core -p paigasus-gateway-core` and `cargo clippy --workspace --all-targets -- -D warnings`. Expected: PASS. Record the counts. If red, stop and report.

No commit.

---

### Task 1: The name grammar in the kernel, with the MCP grammar

**Files:**
- Create: `rs/crates/libs/paigasus-kernel/src/tool_policy/name.rs`
- Modify: `rs/crates/libs/paigasus-kernel/src/tool_policy/mod.rs` (`mod name;` and re-exports)
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/name.rs` (becomes re-exports plus `grammar_of`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/mod.rs:29` (re-export list)
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/import.rs` (`build_entry` L48, `build_manual` L77)
- Modify: `rs/crates/services/paigasus-iam/tests/tool_policies_pg.rs:26`
- Test: `rs/crates/libs/paigasus-kernel/tests/tool_policy_decide.rs` (one new test)

**Interfaces:**
- Produces (`paigasus_kernel::tool_policy`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] #[non_exhaustive] pub enum NameGrammar { Catalog, Mcp }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct ToolName { pub display: String, pub name_key: String }` (moved unchanged)
  - `#[derive(Debug, thiserror::Error, PartialEq, Eq)] #[non_exhaustive] pub enum NameError { Grammar { part: String }, Reserved }` (the `Grammar` message names the grammar that failed)
  - `pub const RESERVED_NAME_KEYS: &[&str] = &["invoketool", "unregistered"];`
  - `pub fn name_key(qualified: &str) -> String` (= `normalise`)
  - `pub fn parse_tool_name(namespace: Option<&str>, name: &str, grammar: NameGrammar) -> Result<ToolName, NameError>`
  - `pub fn parse_qualified(qualified: &str, grammar: NameGrammar) -> Result<ToolName, NameError>`
  - `pub fn is_valid_name_part(name: &str, grammar: NameGrammar) -> bool`
- Produces (`paigasus_iam_core::tool_policy`): `pub fn grammar_of(source: ToolSource) -> NameGrammar`, and `pub use paigasus_kernel::tool_policy::{NameError, NameGrammar, RESERVED_NAME_KEYS, ToolName, name_key, parse_qualified, parse_tool_name};`

- [ ] **Step 1: Write the failing tests** (unit tests in the kernel `name.rs`, ported from the iam-core tests plus these):

```rust
#[test] fn the_catalog_grammar_is_unchanged() {
    assert!(parse_qualified("gh.Search", NameGrammar::Catalog).is_ok());
    assert!(matches!(parse_qualified("gh.repos.list", NameGrammar::Catalog), Err(NameError::Grammar { .. })));
    assert!(!is_valid_name_part(&"a".repeat(65), NameGrammar::Catalog));
}
#[test] fn the_mcp_grammar_allows_dots_and_128_chars() {
    let n = parse_qualified("github.repos.list", NameGrammar::Mcp).unwrap();
    assert_eq!((n.display.as_str(), n.name_key.as_str()), ("github.repos.list", "github.repos.list"));
    assert!(is_valid_name_part(&"a".repeat(128), NameGrammar::Mcp));
    assert!(!is_valid_name_part(&"a".repeat(129), NameGrammar::Mcp));
    for bad in ["a b", "a/b", "a,b", "\u{e9}", ""] { assert!(!is_valid_name_part(bad, NameGrammar::Mcp), "{bad:?}"); }
}
#[test] fn the_namespace_keeps_the_catalog_grammar() {
    assert!(matches!(parse_tool_name(Some("git.hub"), "x", NameGrammar::Mcp), Err(NameError::Grammar { part }) if part == "git.hub"));
}
#[test] fn mcp_names_with_odd_dots_keep_their_text() {                       // Review Focus 1
    assert_eq!(parse_tool_name(Some("github"), "a..b", NameGrammar::Mcp).unwrap().name_key, "github.a..b");
    assert_eq!(parse_tool_name(Some("github"), ".x", NameGrammar::Mcp).unwrap().name_key, "github..x");
    assert_eq!(parse_qualified("github..x", NameGrammar::Mcp).unwrap().display, "github..x");
}
#[test] fn an_empty_part_is_a_grammar_error() {                             // Review Focus 2
    for g in [NameGrammar::Catalog, NameGrammar::Mcp] {
        assert!(matches!(parse_qualified("github.", g), Err(NameError::Grammar { .. })));
        assert!(matches!(parse_qualified(".list", g), Err(NameError::Grammar { .. })));
    }
}
#[test] fn reserved_keys_stay_reserved_in_both_grammars() { /* "InvokeTool", " unregistered" → Reserved */ }
```

In `tests/tool_policy_decide.rs`:

```rust
#[test] fn a_dotted_mcp_action_compiles_and_decides() {
    // tenant: @id("p") permit(principal, action == Pgs::Gateway::Action::"github.repos.list", resource);
    // catalog: ["github.repos.list"]. decide(ToolInvocation::new("github.repos.list", ToolInput::Json("{}".into()), Declared::Yes), ..)
    // → Effect::Allow; "github.repos.lisT" (normalised) → Allow; "github.repos.delete" → Deny.
}
```

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy name a_dotted_mcp_action`. Expected: FAIL (no `name` module).
- [ ] **Step 3: Implement.** Move the body of `paigasus-iam-core/src/tool_policy/name.rs` into the kernel file. `parse_qualified` splits with `split_once('.')` (first dot). `check_part(part, grammar)`: non-empty; `Catalog` ≤ 64 bytes of `[A-Za-z0-9_-]`; `Mcp` ≤ 128 bytes of `[A-Za-z0-9_.-]`. The namespace always uses `Catalog`. iam-core `name.rs` keeps only `grammar_of` and the re-export; `build_entry` passes `grammar_of(source)`, `build_manual` passes `NameGrammar::Catalog`.
- [ ] **Step 4: Run.** Same command, plus `cargo nextest run -p paigasus-iam-core` and `cargo nextest run -p paigasus-iam --test tool_policies_pg` (Docker). Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): move the tool name grammar into the kernel and widen it for MCP names`.

---

### Task 2: `ImportTools` skips an out-of-grammar MCP name

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/import.rs` (`parse_item` L131, MCP arm L135)
- Test: same file (unit tests); `rs/crates/services/paigasus-iam/tests/grpc_tool_policies.rs` (one test)

**Interfaces:**
- Consumes: `is_valid_name_part`, `NameGrammar::Mcp` (Task 1).
- Produces: the skip type string `pub const SKIP_INVALID_NAME: &str = "invalid_name";` in `import.rs`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn an_mcp_name_outside_the_grammar_is_skipped_not_refused() {
    let doc = json!({"tools":[{"name":"ok.tool","inputSchema":{"type":"object"}},{"name":"bad name"},{"name":"x".repeat(129)}]});
    let r = parse_import(ImportFormat::McpToolsList, &doc, Some("github"), &limits()).unwrap();
    assert_eq!(r.tools.iter().map(|t| t.name.name_key.as_str()).collect::<Vec<_>>(), ["github.ok.tool"]);
    assert_eq!(r.skipped, vec![(1, SKIP_INVALID_NAME.to_string()), (2, SKIP_INVALID_NAME.to_string())]);
}
#[test] fn an_mcp_item_with_no_string_name_is_still_refused() { /* {"tools":[{"name":7}]} → Err with tool-catalog-invalid problem */ }
#[test] fn an_openai_name_with_a_dot_is_still_refused() { /* OpenAiChatCompletions function name "a.b" → Err */ }
```

gRPC test `import_tools_mcp_reports_skipped_invalid_names`: the accepted payload has `skipped == [SkippedImportEntry { index: 1, r#type: "invalid_name" }]`.

- [ ] **Step 2: Run.** `cargo nextest run -p paigasus-iam-core import`. Expected: FAIL.
- [ ] **Step 3: Implement.** In the MCP arm: a string `name` for which `!is_valid_name_part(name, NameGrammar::Mcp)` returns `Parsed::Skip(SKIP_INVALID_NAME.into())`.
- [ ] **Step 4: Run.** Same, plus `cargo nextest run -p paigasus-iam --test grpc_tool_policies import_tools_mcp`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): skip MCP tool names outside the MCP grammar on import`.

---

### Task 3: Required `context.request.key` in the kernel and at every call site

**Files:**
- Modify: `rs/crates/libs/paigasus-kernel/src/tool_policy/types.rs` (`RequestInfo` L50-65)
- Modify: `rs/crates/libs/paigasus-kernel/src/tool_policy/decide.rs` (the `request` record at ~L152-158)
- Modify every `RequestInfo::new` call site: kernel `types.rs:216`, `optimistic.rs:330`, `tests/tool_policy_decide.rs:22,205,220`, `tests/tool_policy_props.rs:175`; gateway-core `src/screen.rs:584`, `src/policy/calls.rs:273`, `src/policy/plan.rs:934`, `src/policy/mapping.rs:222`, `src/decision_log/build.rs:246`, `src/decision_log/record.rs:419`, `tests/history_parity.rs:210`, `tests/debug_canary.rs:31`, `tests/request_rewrite.rs:36`; gateway `src/application/tool_policy/request.rs:422,462`
- Modify: `rs/crates/libs/paigasus-gateway-core/src/decision_log/trace.rs:137-139` (C2)

**Interfaces:**
- Produces: `pub struct RequestInfo { pub scope: String, pub ingress: String, pub model: String, pub key: String }` and `pub fn new(scope: impl Into<String>, ingress: impl Into<String>, model: impl Into<String>, key: impl Into<String>) -> Self`. `key` is the API key id, `""` for an OIDC caller.
- The gateway fills `key` from `DecisionContext::api_key_id` (`paigasus-gateway-core/src/decider.rs:36`): `ctx.api_key_id.clone().unwrap_or_default()`.

- [ ] **Step 1: Write the failing tests.**

```rust
// kernel tests/tool_policy_decide.rs
#[test] fn a_key_level_forbid_denies_only_that_key() {
    // tenant: permit all InvokeTool; @id("k") forbid(principal, action, resource) when { context.request.key == "key-1" };
    // RequestInfo::new(scope, "chat_completions", "m", "key-1") → Deny; "key-2" → Allow; "" → Allow.
}
#[test] fn a_forbid_on_an_absent_attribute_errors_and_denies() {
    // forbid ... when { context.request.nope == "x" } → Deny with errored_forbid (documents the O3 mechanism)
}
// gateway-core decision_log/trace.rs
#[test] fn the_trace_line_carries_the_key() { /* record.api_key_id = Some("k1") → text contains `key: "k1"` inside `request: {…}` */ }
#[test] fn the_trace_line_escapes_the_key() { /* api_key_id = "a\"b\\c" → escaped like scope */ }            // Review Focus 4
// gateway application/tool_policy/request.rs (unit test module)
#[test] fn the_request_facts_carry_the_api_key_id() { /* ctx with api_key_id Some("k1") → facts.request.key == "k1"; OIDC → "" */ }
```

- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-kernel --features tool-policy key`. Expected: FAIL (compile error: `new` takes three arguments).
- [ ] **Step 3: Implement.** Add the field and the fourth argument. Add `("key", string(&facts.request.key))` to the `request` record. Update every call site (tests pass `""` unless the test is about the key). Add `key: "{key}"` after `model` in the trace format with `key = escape(record.api_key_id.as_deref().unwrap_or(""))`.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-kernel --features tool-policy -p paigasus-gateway-core -p paigasus-gateway`. Expected: PASS. Also run the kernel parity crate: `cargo nextest run -p paigasus-kernel-parity`.
- [ ] **Step 5: Commit.** `feat(rs): add the required request key to the tool-policy context`.

---

### Task 4: Cedar schema revision 3 with `request.key`

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/schema.rs` (L21 revision, `RequestInfo` common type L72-78, L420 hash)
- Modify: `rs/tools/paigasus-policy-compiler/protocol/fixtures/base_schema.json` (regenerated)
- Modify: `rs/crates/libs/paigasus-iam-core/tests/detector_policies.rs:61`, `rs/crates/services/paigasus-iam/tests/tool_policies_held_pg.rs:701` (pinned value 2 → 3)
- Test: `rs/crates/libs/paigasus-iam-core/src/tool_policy/compare.rs` (one test)

- [ ] **Step 1: Write the failing tests.**

```rust
// schema.rs
#[test] fn the_request_record_declares_a_required_key() {
    let s = base_schema_json();
    assert_eq!(s["Pgs::Gateway"]["commonTypes"]["RequestInfo"]["attributes"]["key"], json!({"type":"String","required":true}));
}
#[test] fn a_policy_on_context_request_key_validates() { /* validate `forbid(...) when { context.request.key == "k" };` against the tenant schema → ok */ }
// compare.rs
#[test] fn revision_3_is_additive_over_revision_2() { /* the old RequestInfo without key vs the new one → outputs_equivalent_for_recompile is true */ }
```

- [ ] **Step 2: Run.** `cargo nextest run -p paigasus-iam-core schema compare`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add `"key": {"type":"String","required":true}`. Set `TOOL_SCHEMA_REVISION = 3` and extend its doc ("3: `context.request.key`, additive"). Regenerate the fixture with `PAIGASUS_WRITE_FIXTURES=1 cargo nextest run -p paigasus-iam-core the_base_schema_fixture_is_current`, then run without the variable. Replace `EXPECTED_TOOL_SCHEMA_HASH` with the value that the pin test prints. Update the two pinned asserts.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-iam-core`, `cargo nextest run -p paigasus-iam --test tool_policies_held_pg` (Docker), and the compiler workspace: `( cd rs/tools/paigasus-policy-compiler && cargo nextest run --locked )`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add request.key to the tool-policy schema as revision 3`.

---

### Task 5: Actions, the `mcp_user` role and starter revision 12

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (variants, `ALL` ~L165, wire names ~L232, `is_write` L270, test lists ~L427 and ~L533)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs` (`SCHEMA_SRC` action list L19-33, the action test at ~L93)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (`ORG_ADMIN_ACTIONS` L162, new `MCP_USER_ACTIONS`, `system_roles()` ~L265, `STARTER_POLICY_IDS` ~L92, doc "twelve" → "thirteen", L85 revision, L117 hash, history doc L47-84)

**Interfaces:**
- Produces: `Action::InvokeMcpTool` (wire `"InvokeMcpTool"`, write), `Action::ManageMcpServers` (`"ManageMcpServers"`, write), `Action::ReadMcpServers` (`"ReadMcpServers"`, read). `const MCP_USER_ACTIONS: &[Action] = &[Action::InvokeMcpTool];`. Role `mcp_user`, `scope_kinds: vec![NodeKind::Organization, NodeKind::Team, NodeKind::Project]`, description "Call MCP tools through the gateway within a scope subtree (org/team/project).".

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn the_mcp_actions_are_classified() {
    assert!(Action::InvokeMcpTool.is_write() && Action::ManageMcpServers.is_write() && !Action::ReadMcpServers.is_write());
}
#[test] fn the_mcp_actions_validate_against_the_embedded_schema() { /* the SMA-774 test shape for the three names */ }
#[test] fn mcp_user_holds_only_invoke_mcp_tool() { /* system_roles(): key "mcp_user", actions == [InvokeMcpTool], three scope kinds */ }
#[test] fn gateway_user_does_not_allow_invoke_mcp_tool() { /* GATEWAY_USER_ACTIONS == [InvokeModel] */ }     // Review Focus 5
#[test] fn only_org_admin_holds_the_registry_actions() { /* ORG_ADMIN has Manage+Read; ORG_MEMBER has neither */ }
#[test] fn forbid_archived_writes_covers_invoke_mcp_tool() { /* the forbid-archived-writes policy text names Pgs::Iam::Action::"InvokeMcpTool" */ }
```

- [ ] **Step 2: Run.** `cargo nextest run -p paigasus-iam-core authz`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add the variants in every exhaustive list. Set `STARTER_POLICY_REVISION = 12` with a history line ("12: MCP actions and `mcp_user`"). Run the pin test, take the printed hash into `EXPECTED_STARTER_CONTENT_HASH`.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-iam-core` and `cargo nextest run -p paigasus-iam --test authz_people_model_access` (Docker; the boot reconcile adds the role). Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the MCP actions and the mcp_user system role`.

---

### Task 6: Contracts — the IAM error reasons

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (IAM range, after 65)
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`)
- Generated: `rs/crates/libs/paigasus-proto/src/generated/**`, the Python and TS generated trees

**Interfaces:** `ERROR_REASON_MCP_SERVER_LABEL_INVALID = 66; ERROR_REASON_MCP_SERVER_URL_INVALID = 67; ERROR_REASON_MCP_SERVER_LIMIT_EXCEEDED = 68; ERROR_REASON_MCP_SERVER_DUPLICATE_LABEL = 69;` Wire names: `mcp-server-label-invalid`, `mcp-server-url-invalid`, `mcp-server-limit-exceeded`, `mcp-server-duplicate-label` (P-9).

The `iam.proto` RPCs are in Task 9, not here. tonic makes a new RPC a required method of the `ToolPolicyService` trait, so `paigasus-iam` compiles only when the RPCs and their handlers land in one commit.

- [ ] **Step 1: Write the failing test.** Extend `EXPECTED_REASONS` in `paigasus-proto/src/error.rs` with the four rows.
- [ ] **Step 2: Run.** `cd rs && cargo nextest run -p paigasus-proto`. Expected: FAIL.
- [ ] **Step 3: Implement.** Edit `error.proto`, then `buf format -w` in `contracts/` and `moon run contracts:generate --force`.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-proto` and `moon run contracts:breaking`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(contracts): add the IAM error reasons of the MCP server registry`.

---

### Task 7: Migration `m0020_mcp_server` and the repository

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0020_mcp_server.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/mod.rs` (`mod` line and `Box::new` entry after m0019)
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/entities/mcp_server.rs` (and its `mod` line)
- Create: `rs/crates/libs/paigasus-iam-core/src/tool_policy/mcp.rs` (domain types and port)
- Modify: `rs/crates/libs/paigasus-iam-core/src/tool_policy/mod.rs`
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_mcp_servers.rs`
- Test: `rs/crates/services/paigasus-iam/tests/mcp_servers_pg.rs` (Docker)

**Interfaces:**
- SQL (raw, as m0019, with `SET LOCAL lock_timeout = '5s'`):
  ```sql
  CREATE TABLE mcp_server (
    org_id UUID NOT NULL REFERENCES "organization"(id) ON DELETE CASCADE,
    label_key TEXT NOT NULL, label TEXT NOT NULL, url TEXT NOT NULL,
    enabled BOOLEAN NOT NULL, created_at TIMESTAMPTZ NOT NULL, updated_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (org_id, label_key),
    CHECK (label ~ '^[A-Za-z0-9_-]{1,64}$'), CHECK (octet_length(url) <= 2048));
  ```
  `down`: `DROP TABLE IF EXISTS mcp_server`.
- iam-core `mcp.rs`:
  - `pub struct McpServer { pub label: String, pub label_key: String, pub url: String, pub enabled: bool, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }`
  - `#[async_trait] pub trait McpServerRepository: Send + Sync { async fn list(&self, org: Uuid) -> Result<Vec<McpServer>, RepositoryError>; async fn list_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Vec<McpServer>, RepositoryError>; async fn upsert_in(&self, tx: &dyn Transaction, server: &McpServer) -> Result<(), RepositoryError>; async fn delete_in(&self, tx: &dyn Transaction, org: Uuid, label_key: &str) -> Result<bool, RepositoryError>; }`
  - `list_in` takes `FOR UPDATE` on the org's rows plus a `pg_advisory_xact_lock` on the org, so two concurrent puts cannot both pass the count limit.

- [ ] **Step 1: Write the failing tests** (`tests/mcp_servers_pg.rs`, `start_or_skip` from `paigasus-test-docker`):
  - `the_migration_creates_and_drops_the_table`
  - `upsert_then_list_round_trips_and_orders_by_label_key`
  - `a_label_outside_the_grammar_violates_the_check` (raw insert of `"a b"` fails)
  - `deleting_an_org_cascades`
  - `delete_returns_false_for_an_absent_label`
  - `two_concurrent_inserts_serialise_on_the_org_lock` (two transactions; the second `list_in` waits until the first commits)
- [ ] **Step 2: Run.** `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test mcp_servers_pg`. Expected: FAIL.
- [ ] **Step 3: Implement** the migration, the entity and `PgMcpServerRepository`, following `pg_tool_policies.rs`.
- [ ] **Step 4: Run.** Same. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the mcp_server table and its repository`.

---

### Task 8: The registry service: rules, limit, audit and event

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/application/tool_policies/mcp_servers.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/tool_policies/mod.rs` (service fields: `mcp: Arc<dyn McpServerRepository>`, limit)
- Modify: `rs/crates/services/paigasus-iam/src/application/tool_policies/events.rs` (new builder)
- Modify: `rs/crates/services/paigasus-iam/src/application/tool_policies/fetch.rs` (`CompiledTenant.mcp_servers`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/domain_event.rs` (`EventType::McpServersChanged`, `ALL` ~L68, `as_wire` ~L105, parse ~L136)
- Modify: `rs/crates/services/paigasus-iam/src/application/error.rs` (four `TenancyError` variants and their codes; the existing membership test covers them)
- Modify: `rs/crates/services/paigasus-iam/src/config.rs` (`ToolPoliciesConfig.max_mcp_servers` L351-386, defaults L1104-1128, mapping ~L1147, `validate` ~L1720: must be 1..=1000)
- Modify: `rs/crates/services/paigasus-iam/iam.toml.example` (next to L279)

**Interfaces:**
- `pub async fn put_mcp_server(&self, actor: &Prn, org: Uuid, label: &str, url: &str, enabled: bool) -> Result<PutMcpOutcome, TenancyError>` — authorize `ManageMcpServers` at the org.
- `pub async fn delete_mcp_server(&self, actor: &Prn, org: Uuid, label: &str) -> Result<bool, TenancyError>` — `ManageMcpServers`.
- `pub async fn list_mcp_servers(&self, actor: &Prn, org: Uuid) -> Result<Vec<McpServer>, TenancyError>` — `ReadMcpServers`.
- `pub struct PutMcpOutcome { pub server: McpServer, pub created: bool, pub url_changed: bool }`
- `pub(crate) fn validate_label(label: &str) -> Result<String /* label_key */, TenancyError>`; `pub(crate) fn validate_url(raw: &str) -> Result<url::Url, TenancyError>`; `pub(crate) fn audit_url(u: &url::Url) -> String` (P-4).
- `pub(crate) fn mcp_servers_changed(ids: &impl IdGenerator, corr: Uuid, actor: &Prn, org_prn: &Prn, org: Uuid, now: DateTime<Utc>) -> DomainEvent` — `schema_version: 1`, payload `{"org_id": "<uuid>"}` only (no label, no URL).
- Audit actions `"PutMcpServer"` and `"DeleteMcpServer"`; detail `{"label", "url": audit_url, "enabled", "created", "url_changed"}` (delete: `{"label"}`).
- `CompiledTenant { …, pub mcp_servers: Vec<McpServer> }` — enabled rows only, read after the floor version.

- [ ] **Step 1: Write the failing tests** (unit tests in `mcp_servers.rs`, with the in-memory fakes that `tool_policies/mod.rs` tests use):

```rust
#[test] fn url_rules_cover_empty_query_and_ipv6() {                           // Review Focus 3
    for ok in ["https://mcp.example.com/mcp", "http://10.0.0.5:8080/x", "https://[2001:db8::1]:8443/mcp"] { assert!(validate_url(ok).is_ok(), "{ok}"); }
    for bad in ["ftp://h/x", "https://u:p@h/x", "https://h/x?a=1", "http://h:8080/mcp?", "https://h/x#f", "https:///x",
                "https://[fe80::1%25eth0]/x", &format!("https://h/{}", "a".repeat(2040))] {
        assert!(matches!(validate_url(bad), Err(TenancyError::McpServerUrlInvalid { .. })), "{bad}");
    }
}
#[test] fn audit_url_matches_the_redact_url_rule() {
    // fixtures: "https://mcp.example.com/secret/path" → "https://mcp.example.com"; "http://10.0.0.5:8080/x" → "http://10.0.0.5:8080"
}
#[tokio::test] async fn a_put_writes_an_audit_entry_and_one_event_in_one_transaction() { /* audit action PutMcpServer, outbox event iam.policy.mcp_servers.changed, payload has only org_id */ }
#[tokio::test] async fn a_url_change_is_marked_in_the_audit_detail() { /* second put with a new url → url_changed true, created false */ }
#[tokio::test] async fn a_case_variant_label_is_a_duplicate() { /* put "GitHub" after "github" → McpServerDuplicateLabel */ }
#[tokio::test] async fn the_fifty_first_server_is_refused() { /* max_mcp_servers = 50; an update of an existing label at 50 is allowed */ }
#[tokio::test] async fn deleting_an_absent_label_writes_nothing() { /* Ok(false), no audit, no event */ }
#[tokio::test] async fn an_org_member_cannot_list_servers() { /* ReadMcpServers denied → AuthzDenied */ }
#[tokio::test] async fn get_compiled_returns_only_enabled_servers() { /* two servers, one disabled → mcp_servers has one */ }
#[test] fn the_event_wire_name_round_trips() { /* EventType::parse("iam.policy.mcp_servers.changed") == McpServersChanged */ }
```

Config test in `config.rs`: `max_mcp_servers_defaults_to_50_and_rejects_zero`.

- [ ] **Step 2: Run.** `cargo nextest run -p paigasus-iam -p paigasus-iam-core mcp`. Expected: FAIL.
- [ ] **Step 3: Implement.** One transaction per write: lock and list (`list_in`), check the limit and the duplicate, upsert, `self.audit.record`, `outbox.enqueue(mcp_servers_changed(..))`. `validate_url` parses with `url::Url::parse`, then checks the raw text for `?` and `#` (the parser drops an empty query), `u.username().is_empty() && u.password().is_none()`, `u.host().is_some()`, and the length. The IPv6 zone id fails `url::Url::parse` already; the test pins it.
- [ ] **Step 4: Run.** Same. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the MCP server registry service with audit and event`.

---

### Task 9: Contracts and transports — the RPCs, gRPC, HTTP and the fetch field

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto` (`ToolPolicyService` L1431-1452, `GetCompiledToolPoliciesResponse` L1305, new messages)
- Generated: `rs/crates/libs/paigasus-proto/src/generated/**`, the Python and TS generated trees
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/tool_policies.rs` (three methods after `import_tools` L358; `get_compiled_tool_policies` L481-498 sets `mcp_servers`)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/tool_policies.rs` (routes after L51)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/boot.rs` (wire `PgMcpServerRepository` and the limit)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_mcp_servers.rs`, `rs/crates/services/paigasus-iam/tests/http_tool_policies.rs` (new cases)

**Interfaces:**
- Proto:
  ```proto
  message McpServer { string label = 1; string url = 2; bool enabled = 3; google.protobuf.Timestamp created_at = 4; google.protobuf.Timestamp updated_at = 5; }
  message PutMcpServerRequest { string org_prn = 1; string label = 2; string url = 3; bool enabled = 4; }
  message PutMcpServerResponse { McpServer server = 1; bool created = 2; bool url_changed = 3; }
  message DeleteMcpServerRequest { string org_prn = 1; string label = 2; }
  message DeleteMcpServerResponse { bool deleted = 1; }
  message ListMcpServersRequest { string org_prn = 1; }
  message ListMcpServersResponse { repeated McpServer servers = 1; }
  // GetCompiledToolPoliciesResponse gets: repeated McpServer mcp_servers = 4;  // enabled servers only (P-8)
  rpc PutMcpServer(PutMcpServerRequest) returns (PutMcpServerResponse);
  rpc DeleteMcpServer(DeleteMcpServerRequest) returns (DeleteMcpServerResponse);
  rpc ListMcpServers(ListMcpServersRequest) returns (ListMcpServersResponse);
  ```
  After the edit: `buf format -w` in `contracts/`, `moon run contracts:generate --force`, `moon run contracts:breaking` (additive, PASS).
- HTTP: `PUT /v1/organizations/{id}/mcp-servers/{label}` (body `{"url","enabled"}`), `DELETE /v1/organizations/{id}/mcp-servers/{label}`, `GET /v1/organizations/{id}/mcp-servers`. JSON field names as the proto (`label`, `url`, `enabled`, `created_at`, `updated_at`; put response adds `created`, `url_changed`).
- gRPC metric labels `record_grpc("ToolPolicy", "PutMcpServer" | "DeleteMcpServer" | "ListMcpServers", …)`.

- [ ] **Step 1: Write the failing tests** (`grpc_mcp_servers.rs`, Docker, the `grpc_tool_policies.rs` harness):
  - `put_list_delete_round_trip`
  - `get_compiled_tool_policies_carries_the_enabled_servers`
  - `the_rpcs_need_the_capability` (`[tool_policies] enabled = false` → `capability-disabled`)
  - `an_invalid_label_maps_to_mcp_server_label_invalid` (status `InvalidArgument`, reason in details)
  - `mcp_user_at_a_team_allows_invoke_mcp_tool_on_that_team` (grant `mcp_user` at a team; `IsAuthorizedSelf(InvokeMcpTool, team PRN)` → true; at the org PRN → false) — Review Focus 5
  - `invoke_mcp_tool_is_denied_on_an_archived_project` (forbid-archived-writes)
  - HTTP: `the_mcp_server_routes_round_trip_over_http`
- [ ] **Step 2: Run.** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_mcp_servers --test http_tool_policies`. Expected: FAIL.
- [ ] **Step 3: Implement.** Map `McpServer` ↔ `pb::McpServer` in the grpc adapter. Errors go through `convert::status_to_grpc` as today.
- [ ] **Step 4: Run.** Same, plus `cargo nextest run -p paigasus-iam --profile iam` for the whole crate. Expected: PASS.
- [ ] **Step 5: Commit** the proto, the generated output and the Rust files together: `feat(rs): add the MCP server registry RPCs and routes`.

---

### Task 10: NATS — the new subject reaches the gateway

**Files:**
- Modify: `ops/nats/permissions.md` (the note at L93-95: add `iam.policy.mcp_servers.changed`)
- Modify: `rs/crates/services/paigasus-iam/tests/nats_permissions.rs` (one test next to the policy tests near L520)

- [ ] **Step 1: Write the failing test.** `the_gateway_consumer_receives_mcp_servers_changed`: the gateway identity's core subscription on `iam.policy.>` receives a JetStream publish by the IAM publisher of an event with `EventType::McpServersChanged`, with subject `iam.policy.mcp_servers.changed`, within `VIOLATION_BUDGET`.
- [ ] **Step 2: Run.** `cd rs && cargo nextest run --locked -p paigasus-iam --test nats_permissions --profile iam-nats the_gateway_consumer_receives_mcp` (Docker). The test passes at once, because the grants already cover the subject (C1). Prove that it can fail: change the subject in the test event to `iam.mcp_servers.changed` (outside `iam.policy.>`), see it FAIL, then undo the edit by hand.
- [ ] **Step 3: Implement.** The doc line only (C1).
- [ ] **Step 4: Run.** `/opt/homebrew/bin/bash ops/nats/check-subjects.sh` and the test. Expected: PASS.
- [ ] **Step 5: Commit.** `test(rs): prove that the gateway receives the MCP registry event`.

---

### Task 11: Documentation for this PR

**Files:**
- Modify: `docs/tool-policies/tenant-guide.md` (§ 3 "Write a policy": a subsection "Narrow by team or key")
- Modify: `docs/ops/RUNBOOK-tool-policies.md` (§ 9 "Compiler or schema changes": revision 3 and the deploy order; § 2: `max_mcp_servers`)

- [ ] **Step 1: Write.** Tenant guide: `context.request.key` (API key id, `""` for OIDC), `context.request.scope` semantics (exact key scope PRN; org PRN for OIDC; string match, no hierarchy), the two examples of spec § 5.6 with the exact action syntax `Pgs::Gateway::Action::"github.delete_repo"`. Runbook: schema revision 3 is additive; deploy the gateway of this release before IAM (O3); `[tool_policies] max_mcp_servers` (default 50). Write in ASD-STE100 style.
- [ ] **Step 2: Check.** Validate both Cedar examples with a scratch test against `tenant_schema_json`. Do not commit the scratch test.
- [ ] **Step 3: Commit.** `docs(repo): document key-level narrowing and the schema revision 3 deploy order`.

---

### Task 12: Red-first proofs and the full gate graph

**Files:** none (proofs are local edits that are restored by deleting the marked change).

- [ ] **Step 1: Red-first proofs.** For each row, make the edit, run the named test, see it FAIL, then undo the edit by hand (never `git checkout --`):

| Feature line | Edit | Test that must fail |
|---|---|---|
| MCP grammar | `check_part` uses the catalog set for `Mcp` | `the_mcp_grammar_allows_dots_and_128_chars` |
| Skip, not refuse | MCP arm returns the grammar error | `an_mcp_name_outside_the_grammar_is_skipped_not_refused` |
| Key in context | remove `("key", …)` from the record | `a_key_level_forbid_denies_only_that_key` |
| Query refused | drop the `?` check | `url_rules_cover_empty_query_and_ipv6` |
| Admin-only read | add `ReadMcpServers` to `ORG_MEMBER_ACTIONS` | `an_org_member_cannot_list_servers` |

- [ ] **Step 2: Full graph.** Run the command between the `ci-targets` markers of the root `CLAUDE.md` with `--base origin/main --include-relations`. Re-run the bash-4+ gates under `/opt/homebrew/bin/bash` as the root `CLAUDE.md` says. Expected: PASS. Record the result.
- [ ] **Step 3: PR notes.** The PR title and body must not contain `SMA-756`. The body states the deploy order (gateway first, then IAM) and C1, C2.

No commit.

## Self-review

- Spec coverage (§ 7 item 1): grammar in the kernel (T1), `skipped` (T2), `request.key` (T3) and schema revision 3 (T4), `InvokeMcpTool`, the registry actions, `mcp_user`, starter 12 (T5), reasons (T6), RPCs (T9), `m0020` (T7), URL rules, limit, audit with `url_changed`, event, fetch field (T8, T9), the NATS subject (T10, C1), docs (T11). § 5.1.3 case rule and the gateway hiding are PR 2.
- The `iam.proto` RPCs are in Task 9 with their handlers, because tonic makes each new RPC a required trait method. Task 6 holds only the error reasons, which Task 8 needs.
- Type names used across tasks: `NameGrammar`, `ToolName`, `RequestInfo::new(…, key)`, `McpServer`, `McpServerRepository`, `PutMcpOutcome`, `EventType::McpServersChanged`.
