# SMA-742 Remove the six single-field PRN accessors — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remove `prnErrorKind`, `prnService`, `prnRegion`, `prnOrg`, `prnResourceType` and
`prnResourceId` from `@paigasus/kernel`, `@paigasus/node-bindings` and `@paigasus/wasm`, remove the
ESLint rule that guarded them, and release the kernel family as 0.4.0. A second PR fixes the
`actor.proto` comment.

**Architecture:** First move every test off the six (they use `prnParse`), and move the one
unrelated ESLint check. Then remove the rule. Then remove the six from TS and Rust in one atomic
commit, regenerate the committed wasm binary and napi glue, and add a type-level absence test.
Last, touch one kernel doc comment so that release-plz releases the family.

**Tech Stack:** TypeScript, vitest (projects `node` and `browser`), the TypeScript language
service, ESLint flat config, Rust (napi-rs, wasm-bindgen), Moon, release-plz, buf.

**Spec:** `docs/superpowers/specs/2026-11-29-sma-742-remove-prn-accessors-design.md` (approved).

## Global Constraints

- Every source file opens with `// SPDX-License-Identifier: Apache-2.0` (`#` for Python).
- Prefix shell commands with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-742`.
- Moon project ids: `paigasus-kernel-ts`, `paigasus-console-core-ts`, `paigasus-next-config-ts`.
- Branch commits use conventional commits with a scope, and NO `!` and NO `BREAKING CHANGE:`
  footer. The PR title alone carries the `!` (spec § 7.6).
- PR 1 must not touch any file under `rs/crates/libs/paigasus-proto/`, `contracts/`,
  `ts/packages/paigasus-proto/` or `py/packages/paigasus-proto/` (spec D5).
- Do not run `brew install` or any host install. Do not use `git commit --amend` with
  `git reset HEAD~1`. Do not use `--no-verify`.
- To undo a mutation, delete the marked insert. Do not use `git checkout --` (it also reverts the
  fix under test).
- The six names, for every list in this plan:
  `['prnErrorKind', 'prnService', 'prnRegion', 'prnOrg', 'prnResourceType', 'prnResourceId']`.

## Review Focus

1. A module that does not resolve in the absence test. Expected: the test fails (per-module
   presence assertion, Task 5 Step 1), not a vacuous pass.
2. A name that comes back in the napi binary only (not in `index.d.ts`). Expected: the runtime
   check on `@paigasus/node-bindings` and its `default` fails (Task 5 Step 1, mutation M5).
3. A stale installed copy of the bindings in `ts/node_modules` after the regeneration. Expected:
   the reinstall step runs before the absence test (Task 5 Step 7), and `check-installed-bindings`
   passes.
4. A later ESLint block that replaces the boundary options on TS files. Expected: the moved
   boundary row fails (Task 1, red-first).
5. An invalid PRN given to `prnCanonicalize`. Expected: it throws its `error_kind` token (Task 2
   Step 1).

---

## PR 1 — branch `feature/sma-742-remove-prn-accessors`

### Task 1: Move the TS boundary-rule row into `boundaries.test.ts`

**Files:**
- Modify: `ts/packages/paigasus-next-config/tests/boundaries.test.ts`
- Modify: `ts/packages/paigasus-next-config/tests/kernel-accessor-rules.test.ts:133-145` (remove the
  moved block)

**Interfaces:** none.

- [ ] **Step 1: Copy the test** `'keeps the console-core boundary rule on the same TS file through
  the REAL config'` (lines 133-145) into `boundaries.test.ts`, with its spec comment. Bring the
  constants it needs: `TS_ROOT`, `LIVE_PATH = 'packages/paigasus-console-core/src/prn-tenancy.ts'`,
  `REAL_CONFIG_TIMEOUT = 120_000`. Reuse a constant that `boundaries.test.ts` already has, if the
  value is the same. Assertions stay exactly:
  `expect(messages.filter((m) => m.fatal === true)).toEqual([])` and
  `expect(messages.filter((m) => m.ruleId === 'no-restricted-imports')).not.toHaveLength(0)`.
- [ ] **Step 2: Remove the block** from `kernel-accessor-rules.test.ts`.
- [ ] **Step 3: Red-first (SMA-725 § 6.3 step 2).** In `ts/eslint.config.js`, add a marked
  block after the boundary blocks, for `packages/paigasus-console-core/src/**/*.ts`, that sets
  `'no-restricted-imports': 'off'` (mark it `// SMA-742 MUTATION`). Run
  `moon run paigasus-next-config-ts:test`. Expected: the moved row FAILS. Record the output.
  Delete the marked block. Run again. Expected: PASS.
- [ ] **Step 4: Commit**
  `git commit -m "test(ts): move the TS boundary-rule row into boundaries.test.ts (SMA-742)"`

### Task 2: Kernel corpus tests and the probe read through `prnParse`

**Files:**
- Modify: `ts/packages/paigasus-kernel/tests/prn-fields.test.ts`, `prn-fields.wasm.test.ts`
- Modify: `ts/packages/paigasus-kernel/tests/prn-canonical.test.ts`, `prn-canonical.wasm.test.ts`
- Modify: `ts/packages/paigasus-kernel/tests/wasm-probe.mjs:66-84`

**Interfaces:**
- Consumes: `prnParse(prn: string): PrnParseResult` from `@paigasus/kernel/napi` (napi files) and
  `@paigasus/kernel` (wasm files); `prnBuild`, `prnCanonicalize` from the same entries;
  `prnParseFields` on the probe's `api`.

- [ ] **Step 1: Rewrite the four test files.** The `.wasm.test.ts` files mirror the napi files and
  keep their current import source. No file imports any of the six.
  - `prn-fields*`: per row,
    `expect(prnParse(prn)).toEqual({ ok: true, service, region, org, resourceType: resource_type, resourceId: resource_id })`
    and `expect(prnBuild(service, region, org, resource_type, resource_id)).toBe(prn)`.
  - `prn-canonical*`: per row, if `error_kind === ''`:
    `expect(prnParse(input).ok).toBe(true)` and `expect(prnCanonicalize(input)).toBe(canonical)`;
    else `expect(prnParse(input)).toEqual({ ok: false, errorKind: error_kind })` and
    `expect(() => prnCanonicalize(input)).toThrow(error_kind)`.
- [ ] **Step 2: Rewrite the probe.** In `wasm-probe.mjs`, the `prn_canonical` loop compares
  `api.prnParseFields(row.input)[0]` with `row.error_kind`, and keeps the `prnCanonicalize` check. The `prn_fields` loop compares
  `JSON.stringify(api.prnParseFields(row.prn))` with
  `JSON.stringify(['', row.service, row.region, row.org, row.resource_type, row.resource_id])`,
  and keeps the `prnBuild` check. Labels name `prnParseFields(…)`. Keep the `checked` keys
  `prn_fields` and `prn_canonical` (pinned by `committed-wasm.test.ts:150`).
- [ ] **Step 3: Run** `moon run paigasus-kernel-ts:test`. Expected: PASS, same test count as before
  plus the new `toThrow` assertions.
- [ ] **Step 4: Mutation.** In `prn-fields.test.ts`, change the expected `resourceType` to
  `'x' + resource_type` (marked). Expected: FAIL. Delete the mutation. Do the same with
  `toThrow('not-a-kind')` in `prn-canonical.test.ts`. Expected: FAIL. Delete it.
- [ ] **Step 5: Commit**
  `git commit -m "test(ts): replay the PRN corpora through prnParse (SMA-742)"`

### Task 3: The console-core delegation guard drops the six from its mock

**Files:**
- Modify: `ts/packages/paigasus-console-core/tests/unit/prn-tenancy-delegation.test.ts:8, 14-24, 32`
  and every use of `OLD_ACCESSORS`

**Interfaces:** consumes `prnParse`, `prnBuild`, `PrnParseResult` from `@paigasus/kernel`.

- [ ] **Step 1: Edit.** The import keeps `prnBuild`, `prnParse`, `type PrnParseResult`. The mock
  factory returns only `prnParse` and `prnBuild`. Delete `OLD_ACCESSORS` and every assertion on
  it. Keep the A4 check that `prnParse` is called exactly once per read. Replace the comment at
  lines 15-16 with: the guard is the closed key set of this mock; vitest throws when code reads a
  key that the factory does not return; `readKernelFields` in `src/prn-tenancy.ts` catches the throw
  and returns null, so the field tests fail; do not add `vi.importActual` to this factory.
- [ ] **Step 2: Run** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck`.
  Expected: PASS.
- [ ] **Step 3: Mutation.** In `src/prn-tenancy.ts`, add a marked call to `prnCanonicalize(prn)`
  (import it from `@paigasus/kernel`) at the start of `readKernelFields`. Expected: field tests
  FAIL. Delete the mutation.
- [ ] **Step 4: Commit**
  `git commit -m "test(ts): the delegation guard mocks only prnParse and prnBuild (SMA-742)"`

### Task 4: Remove the ESLint rule `paigasus/no-single-field-prn-accessor`

**Files:**
- Modify: `ts/packages/paigasus-next-config/src/eslint.mjs:~395-600` (the constants at 401-412, the
  rule near 445-534, the plugin entry at 534, `kernelAccessorRules` at 579-600)
- Modify: `ts/eslint.config.js:10, 98`
- Delete: `ts/packages/paigasus-next-config/tests/kernel-accessor-rules.test.ts`,
  `ts/packages/paigasus-next-config/tests/no-single-field-prn-accessor.test.ts`
- Modify: `ts/CLAUDE.md:118-121` (delete these four lines only; line 122 stays)

**Interfaces:** after this task, `@paigasus/next-config/eslint` exports no `kernelAccessorRules`,
and the plugin `rules` map holds only `no-js-relative-specifier`.

- [ ] **Step 1: Delete** the rule, its helpers that nothing else uses, the export and the plugin
  entry. Remove the import and the spread in `ts/eslint.config.js`. Delete the two test files and
  the `ts/CLAUDE.md` lines.
- [ ] **Step 2: Check for counters.** `git grep -n -E 'kernelAccessorRules|no-single-field|DEPRECATED_PRN_ACCESSORS|PRN_ACCESSOR_MODULE' -- ts`
  Expected: no match outside `docs/`. If a structural test counts plugin rules or config blocks,
  update its expected value.
- [ ] **Step 3: Run** `moon run paigasus-next-config-ts:test paigasus-next-config-ts:typecheck ts:lint ts:fmt`.
  Expected: PASS. `ts:lint` reports no new finding.
- [ ] **Step 4: Commit**
  `git commit -m "refactor(ts): remove the single-field PRN accessor lint rule (SMA-742)"`

### Task 5: Remove the six from the TS surface and both Rust bindings

This task is one commit: the TS imports, the Rust exports and the committed artifacts must change
together.

**Files:**
- Create: `ts/packages/paigasus-kernel/tests/removed-accessors.test.ts`
- Delete: `ts/packages/paigasus-kernel/tests/deprecated-accessors.test.ts`
- Modify: `ts/packages/paigasus-kernel/vitest.config.ts:42` (file list of the `node` project)
- Modify: `ts/packages/paigasus-kernel/src/index.ts`, `src/wasm.ts` (imports, six exports, JSDoc,
  comment at lines 24-27)
- Modify: `ts/packages/paigasus-kernel/src/binding-parity.types.ts` (12 lines)
- Modify: `rs/crates/bindings/paigasus-node-bindings/src/lib.rs:45-86` (six functions)
- Modify: `rs/crates/bindings/paigasus-wasm/src/lib.rs` (six functions)
- Regenerate: `rs/crates/bindings/paigasus-wasm/{paigasus_wasm_bg.wasm, paigasus_wasm_bg.js, paigasus_wasm.d.ts, paigasus_wasm_bg.wasm.d.ts, paigasus_wasm.js}`,
  `rs/crates/bindings/paigasus-node-bindings/{index.js, index.d.ts}`
- Modify: `ts/packages/paigasus-kernel/tests/committed-wasm.test.ts:41, 46-80` (`EXPECTED_EXPORTS`,
  the count comment)
- Modify: `ts/packages/paigasus-kernel/tests/committed-napi-glue.test.ts:115-131` (fixture names)

**Interfaces:**
- Produces: `@paigasus/kernel` and `@paigasus/kernel/napi` export `sum`, `prnCanonicalize`,
  `prnBuild`, `mintUuid7`, `prnCedarEntityType`, `prnCedarEntityId`, `prnParse`, `mint` and the
  type `PrnParseResult`, and nothing of the six.

- [ ] **Step 1: Write the absence test** `removed-accessors.test.ts`. Reuse the language-service
  host, `OPTIONS`, `TIMEOUT = 30_000` and `KERNEL_ROOT` of `deprecated-accessors.test.ts`. Then
  delete that file and put the new name in the `node` project's `include` list.
  - `MODULES = [{ specifier: '@paigasus/kernel', present: 'prnParse', probe: 'tests/__probe_kernel_wasm__.ts' }, { specifier: '@paigasus/kernel/napi', present: 'prnParse', probe: 'tests/__probe_kernel_napi__.ts' }, { specifier: '@paigasus/node-bindings', present: 'prnParseFields', probe: 'tests/__probe_raw_napi__.ts' }, { specifier: '@paigasus/wasm', present: 'prnParseFields', probe: 'tests/__probe_raw_wasm__.ts' }]`.
  - Probe source: one `import { <name> } from '<specifier>';` line for each of the six, then one for
    `present`.
  - `describe.each(MODULES)`, test `'rejects each removed name with exactly one TS2305 at its specifier, and resolves the present name'`:
    the starts of the semantic diagnostics with code 2305, sorted, equal the six positions
    `probeText.indexOf('{ ' + name + ' }') + 2`, sorted; no diagnostic of any code starts at the
    `present` position; and no diagnostic has code 2307 (module not found).
  - Test `'the napi binary exports none of the six, as a named export or on default'`:
    `import * as napi from '@paigasus/node-bindings'`; for each name,
    `expect(Object.keys(napi)).not.toContain(name)` and
    `expect(Object.keys((napi as { default?: object }).default ?? {})).not.toContain(name)`; and
    `expect(typeof napi.prnParseFields).toBe('function')`.
- [ ] **Step 2: Run it red.** `moon run paigasus-kernel-ts:test`. Expected: the absence tests FAIL
  for all four modules (no TS2305; the names are still exported) and the runtime test FAILS.
- [ ] **Step 3: Remove the six in TS.** Edit `src/index.ts`, `src/wasm.ts`,
  `src/binding-parity.types.ts`. The new comment in place of lines 24-27 says that `prnParse` is
  the one PRN read path and that SMA-742 removed the single-field accessors.
- [ ] **Step 4: Remove the six in Rust.** Delete the six `#[napi]` functions and the six wasm
  functions. Run in `rs/`: `cargo fmt --check` and
  `cargo clippy --workspace -- -D warnings`. Expected: PASS. Remove anything clippy reports as dead.
- [ ] **Step 5: Regenerate the wasm artifacts.** `moon run paigasus-kernel-ts:generate-wasm`.
  Expected: exit 0, and the five wasm files change.
- [ ] **Step 6: Regenerate the napi glue, as its own command.**
  `moon run paigasus-kernel-ts:generate-napi-glue`. Expected: exit 0. Then check `index.d.ts`:
  if the build that the kernel `test` task runs rewrites it, commit that output.
- [ ] **Step 7: Reinstall.** `rm -rf ts/node_modules && pnpm -C ts install --frozen-lockfile`.
  Expected: exit 0.
- [ ] **Step 8: Update the committed-artifact tests.** Remove the six from `EXPECTED_EXPORTS`. If
  the measured binary differs in other entries, follow the binary and list each extra change in the
  commit body. Set the count at line 41 to the new number of kernel API exports. In
  `committed-napi-glue.test.ts:115-131`, rename the fixture strings to names that still exist; keep
  the deliberate js/d.ts mismatch (for example `prnBuild` in the js against `prnCanonicalize` in
  the d.ts).
- [ ] **Step 9: Run green.** `moon run paigasus-kernel-ts:test paigasus-kernel-ts:typecheck paigasus-console-core-ts:test paigasus-console-core-ts:typecheck`.
  Expected: PASS, the absence test included.
- [ ] **Step 10: Mutations M1-M5, one at a time.** For each, add a marked insert, run
  `moon run paigasus-kernel-ts:test`, record the FAIL row, delete the insert.
  M1: `export const prnService = prnBuild;` in `src/wasm.ts`. M2: the same in `src/index.ts`.
  M3: `export declare function prnService(s: string): string` in the napi `index.d.ts`.
  M4: the same line in `rs/crates/bindings/paigasus-wasm/paigasus_wasm.d.ts`.
  For M3 and M4, the test reads the installed copy in `ts/node_modules`. A write that replaces
  the file breaks the pnpm hard link. Before each M3/M4 run, check that the installed copy has the
  same inode as the crate file (`stat -f %i` on both). If it does not, run
  `rm -rf ts/node_modules && pnpm -C ts install --frozen-lockfile` after the insert, and again
  after the deletion.
  M5: a stub `#[napi(js_name = "prnService")] pub fn prn_service(s: String) -> String { s }` in the
  napi crate, then rebuild the `.node` through the kernel test task. Expected for M5: the runtime
  test fails. After M5, rebuild once more with the stub deleted and confirm PASS.
- [ ] **Step 11: Grep.** `git grep -n -P '\bprn(ErrorKind|Service|Region|Org|ResourceType|ResourceId)\b'`.
  Expected matches only in: `docs/superpowers/`, `tests/removed-accessors.test.ts`, the
  `actor.proto` comment and its three generated copies (PR 2 fixes them). Any other match is a
  defect.
- [ ] **Step 12: Commit** (no `!`, no breaking footer)
  `git commit -m "feat(rs): remove the six single-field PRN accessors from the TS and JS bindings (SMA-742)"`
  The body lists any extra `EXPECTED_EXPORTS` change from Step 8.

### Task 6: Release the kernel family as 0.4.0

**Files:**
- Modify: `rs/crates/libs/paigasus-kernel/src/wire.rs:14-19` (doc of `prn_parse_fields`)

- [ ] **Step 1: Edit the doc.** Add one paragraph: this function is the one PRN read path of the TS
  and JS bindings (through `prnParse` in `@paigasus/kernel`); the single-field functions exist
  only in the Python binding (SMA-742). No code change.
- [ ] **Step 2: Run** in `rs/`: `cargo fmt --check`, `cargo clippy -p paigasus-kernel -- -D warnings`,
  `cargo test -p paigasus-kernel --doc`. Expected: PASS.
- [ ] **Step 3: Commit**
  `git commit -m "docs(rs): name prnParse as the one TS read path of prn_parse_fields (SMA-742)"`
- [ ] **Step 4: Measure the release.** Make a scratch branch with NO upstream:
  `git switch -c feature/sma-742-release-scratch` (from the branch head), then
  `git reset --soft origin/main` and one commit with the planned squash subject
  `feat(rs)!: remove the six single-field PRN accessors from the TS and JS bindings (SMA-742)`.
  Run `release-plz update` in `rs/` with the repo's `release-plz.toml` (no push, no PR). Record
  which crates change version and to which version. Expected: `paigasus-kernel` 0.3.0 → 0.4.0 and
  no other crate. Then `git switch feature/sma-742-remove-prn-accessors` and
  `git branch -D feature/sma-742-release-scratch`. Discard every file release-plz wrote. If the
  result differs from the expected one, STOP and report to the coordinator.

### Task 7: Full verification of PR 1

- [ ] **Step 1:** In `rs/`: `cargo nextest run --workspace`. Expected: PASS.
- [ ] **Step 2:** The full gate graph from the root `CLAUDE.md` (the `ci-targets` command, with
  `--base origin/main --include-relations`). Follow the root `CLAUDE.md` bash split: re-run each
  gate that needs the other bash directly, and read that result. Record every red row and its
  diagnosis per the `moon-diagnosis` procedure.
- [ ] **Step 3:** Confirm `git diff --stat origin/main...HEAD` touches no path that the Global
  Constraints forbid.

---

## PR 2 — branch `feature/sma-742-actor-proto-comment`

### Task 8: The `actor.proto` comment names a true TS/JS read path

Make a second worktree from `origin/main` at `.claude/worktrees/sma-742-proto`, on branch
`feature/sma-742-actor-proto-comment`. Provision it per the root `CLAUDE.md` (`pnpm -C ts install`,
`uv sync` in `py/`).

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/actor.proto:15-17`
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/paigasus/common/v1/paigasus.common.v1.rs`,
  `ts/packages/paigasus-proto/src/generated/paigasus/common/v1/actor_pb.ts`,
  `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/common/v1/__init__.py`

- [ ] **Step 1: Edit the comment.** Replace the clause "the resource-type accessor is exported from
  the kernel bindings in every language (`prnResourceType` in TS/JS, `prn_resource_type` in
  Rust/Python)" with: "the resource-type segment is readable in every language: `prnParse(prn)`
  returns it as `resourceType` when `ok` is true (TS/JS), `Prn::resource_type()` returns it (Rust),
  and `prn_resource_type` returns it (Python)". Keep the rest of the sentence. Reflow to the file's
  width.
- [ ] **Step 2:** `buf format -w` in `contracts/`, then `moon run contracts:generate`.
- [ ] **Step 3:** `git status`. Expected: exactly the proto file and the three generated files
  changed, none deleted. If a generated file is deleted (BSR rate limit), restore it and run the
  codegen again.
- [ ] **Step 4:** `moon run contracts:fmt contracts:lint contracts:breaking` and the codegen-drift
  check. Expected: PASS.
- [ ] **Step 5: Commit**
  `git commit -m "docs(contracts): name prnParse as the TS/JS read path of the actor resource type (SMA-742)"`
  The PR title is the same subject. It does not release.
