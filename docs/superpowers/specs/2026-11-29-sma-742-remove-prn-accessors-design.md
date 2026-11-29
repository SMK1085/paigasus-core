# SMA-742: remove the six single-field PRN accessors from the TS surface

Status: draft 2, 2026-11-29 (after the spec challenge, § 11). Follow-up of SMA-725 (spec
`2026-10-09-sma-725-deprecate-prn-accessors-design.md`, § 7 L5 and § 8).

## 1. Intent

SMA-725 marked six accessors of `@paigasus/kernel` as `@deprecated`: `prnErrorKind`, `prnService`,
`prnRegion`, `prnOrg`, `prnResourceType` and `prnResourceId`. Each one parses the PRN again.
`prnParse` returns every field or the error kind with one kernel call (SMA-673). SMA-725 decided
"deprecate now, remove later" (D1). This issue does the removal, so that a TS or JS caller can read
a PRN only with one kernel call.

No production code calls the six (measured on `1182944f`: only tests, the delegation guard mock,
the ESLint rule and its tests name them).

The work is in two PRs:

- **PR 1 (this spec, § 7.1 to § 7.6):** remove the six from the kernel TS surface and the napi and
  wasm bindings, and release the kernel family as 0.4.0.
- **PR 2 (§ 7.7):** the `actor.proto` comment. It does not release.

## 2. Goals

- G1. `@paigasus/kernel` exports none of the six, from either entry (`.` = wasm, `./napi`).
- G2. The Rust napi crate (`paigasus-node-bindings`) and the wasm crate (`paigasus-wasm`) export
  none of the six. The committed wasm binary, its JS glue and `.d.ts`, and the committed napi glue
  (`index.js`, `index.d.ts`) are regenerated and agree with the crates.
- G3. The TS corpus replay keeps its coverage: `prn_fields` (with the `prnBuild` round trip) and
  `prn_canonical` (with `prnCanonicalize`) are still replayed on napi, on wasm, and in
  `wasm-probe.mjs --corpus` (the only replay of the published binary, `prebuild.yml:429-430`),
  through `prnParse` or `prnParseFields`.
- G4. A test fails if one of the six names comes back in either kernel entry or in either raw
  binding package. One mutation for each covered module proves that the test fails.
- G5. The ESLint rule `paigasus/no-single-field-prn-accessor` and `kernelAccessorRules` are
  removed, with their tests and their `ts/CLAUDE.md` paragraph. The one unrelated check in those
  tests moves first (§ 7.4).
- G6. The kernel family releases as 0.4.0 on crates.io, PyPI and npm, with a changelog line that
  names the removal (§ 7.6).
- G7. In PR 2, `contracts/proto/paigasus/common/v1/actor.proto:16` gives a true TS/JS way to read the
  resource type. All three generated copies are regenerated.

## 3. Non-goals

- The Python binding keeps its six functions (SMA-673 Q1). The `prn_fields` and `prn_canonical`
  corpora stay, because Python and Rust tests use them.
- The behavior of the Rust kernel (`paigasus-kernel`) does not change. PR 1 changes one doc comment
  in it (§ 7.6), so that release-plz releases the kernel family.
- No change to `prnParse`, `prnParseFields`, `prnBuild`, `prnCanonicalize` or the Cedar functions.

## 4. Anti-goals

- A test that still passes when a removed name comes back (G4 needs mutation runs).
- A loss of `prnBuild` or `prnCanonicalize` corpus coverage in TS or in the probe.
- A committed binary or glue that differs from what `generate-wasm` and `generate-napi-glue` produce.
- A patch release (0.3.x) that removes the six. A `^0.3` consumer must not lose them.
- A proto-family release marked breaking for a comment change.

## 5. Decisions (Sven, 2026-11-29)

- D1. The Rust napi and wasm bindings also drop the six. This is a breaking change in the published
  npm packages `@paigasus/node-bindings` and `@paigasus/wasm` (now 0.3.0).
- D2. The ESLint rule and `kernelAccessorRules` are removed. After D1, the TypeScript compiler
  rejects a named import of a removed name (TS2305) from every package. The G4 test guards a
  return. Known limits are in § 9.
- D3. Approach A (below): rewrite the accessor tests to use `prnParse`.
- D4. Ship the break now as 0.4.0 (§ 7.6).
- D5. The `actor.proto` comment goes in a separate PR that does not release (§ 7.7).

## 6. Approaches

- **A. Rewrite the tests to use `prnParse` (picked).** Cost: small test edits. All corpora stay
  replayed.
- **B. Delete the accessor tests.** The `prn_parse` corpus already covers fields and error kinds.
  Rejected: no TS test would then replay `prn_fields` through `prnBuild` or `prn_canonical` through
  `prnCanonicalize`, and nothing would stop a return of the names.

## 7. Design

### 7.1 Kernel TS surface

- `ts/packages/paigasus-kernel/src/index.ts` and `src/wasm.ts`: remove the six imports, the six
  `export const` lines and their JSDoc. Update the comment at lines 24-27 of each file, which names
  the deleted test and the rule.
- `src/binding-parity.types.ts`: remove the six `Exact<…>` lines and their `void` lines.

### 7.2 Rust bindings

- `rs/crates/bindings/paigasus-node-bindings/src/lib.rs`: remove `prn_error_kind`, `prn_service`,
  `prn_region`, `prn_org`, `prn_resource_type` and `prn_resource_id`.
- `rs/crates/bindings/paigasus-wasm/src/lib.rs`: remove the same six.
- The challenger read the code and found no helper that becomes dead (`to_napi`, `PrnError`, `Prn`,
  `JsError` stay in use). This is inferred, not measured: clippy with `-D warnings` decides.
- Regenerate with the kernel's Moon tasks `generate-wasm` and `generate-napi-glue`. Run
  `generate-napi-glue` as its own command (`moon.yml:340-342`). Commit the result
  (`paigasus_wasm_bg.wasm`, `paigasus_wasm_bg.js`, `paigasus_wasm.d.ts`,
  `paigasus_wasm_bg.wasm.d.ts`, `paigasus_wasm.js`, napi `index.js` and `index.d.ts`). Then run
  `rm -rf ts/node_modules && pnpm -C ts install`, because the `check-installed-bindings` preflight
  fails until the installed copy is fresh.
- `tests/committed-wasm.test.ts`: remove the six from `EXPECTED_EXPORTS`. If the regenerated binary
  changes other entries, the list follows the measured binary. The plan records each such change.
  Update the comment at line 41 ("Thirteen of the exports are the kernel's own API") to the new
  count.
- `tests/committed-napi-glue.test.ts` has no list of expected names. Its "the gate helpers can
  fail" fixtures (lines 115-131) use the six as synthetic strings. Rename them to names that still
  exist. Keep the deliberate js/d.ts mismatch at lines 116-117 (for example `prnBuild` against
  `prnCanonicalize`), so that the "undeclared" row keeps its point.

### 7.3 Tests (approach A)

- `prn-fields.test.ts` and `prn-fields.wasm.test.ts`: for each `prn_fields` row, assert
  `prnParse(prn)` equals `{ ok: true, service, region, org, resourceType, resourceId }`, and keep
  `prnBuild(…) === prn`.
- `prn-canonical.test.ts` and `prn-canonical.wasm.test.ts`: for each `prn_canonical` row, assert
  the `prnParse(input)` verdict: `ok: true` when `error_kind` is `""`, else
  `{ ok: false, errorKind: error_kind }`. Keep `prnCanonicalize(input) === canonical` for valid
  rows. Add `expect(() => prnCanonicalize(input)).toThrow(error_kind)` for invalid rows (no TS test
  checks this token today).
- `tests/wasm-probe.mjs`: replace the six accessor calls with `prnParseFields` checks on the same
  rows. Keep the `prnBuild` round trip and the `prnCanonicalize` check. Keep the `prn_fields` and
  `prn_canonical` keys of `checked`, which `committed-wasm.test.ts:150` pins. A change to this file
  starts `prebuild.yml` on the PR (`prebuild.yml:59`). This is expected.
- **G4, `deprecated-accessors.test.ts` becomes `removed-accessors.test.ts`** (update the file list
  in `vitest.config.ts`). It keeps the language-service setup of the old file and runs in the
  `node` project:
  - For each of the four specifiers (`@paigasus/kernel`, `@paigasus/kernel/napi`,
    `@paigasus/node-bindings`, `@paigasus/wasm`), a probe file imports each of the six names and
    one present name (`prnParse` for the kernel entries, `prnParseFields` for the raw packages).
  - Assert exactly one TS2305 at each of the six import specifiers, per module, and no diagnostic
    at the present name. The presence assertion is per module, so an unresolved module cannot pass.
  - Add a runtime check on `@paigasus/node-bindings`: none of the six is a key of the module or of
    its `default`. The napi binary has no literal export list (`index.js:837` sets
    `module.exports = nativeBinding`), and `EXPECTED_EXPORTS` covers the wasm binary only.
  - The language service reads the installed `.d.ts` of the raw packages. The reinstall in § 7.2
    must run before this test.
  - Mutations, one per covered module: add one name back to `src/wasm.ts`, to `src/index.ts`, to
    the napi `index.d.ts`, to the wasm `paigasus_wasm.d.ts`, and to the napi binary (a stub
    `#[napi]` fn, rebuilt). Each must red the test. Restore by deleting the marked insert, not with
    `git checkout --`.
- `ts/packages/paigasus-console-core/tests/unit/prn-tenancy-delegation.test.ts`: remove the six
  from the `vi.mock` factory, the import and `OLD_ACCESSORS`. Replace the comment at lines 15-16.
  The new comment says that the guard is the closed key set of the mock: vitest throws when code
  reads a key that the factory does not return, `readKernelFields` (`src/prn-tenancy.ts:66-78`)
  catches the throw and returns null, and the field tests then fail. The comment forbids
  `vi.importActual` in that factory. The A4 test keeps its check that `prnParse` is called exactly
  once per read. The builder confirms that every other assertion in the file still holds.

### 7.4 ESLint rule

- First, move the `it(...)` block at
  `ts/packages/paigasus-next-config/tests/kernel-accessor-rules.test.ts:133-145` into
  `tests/boundaries.test.ts`, with its 120 s timeout and its `fatal` check. It is the only check that
  the core `no-restricted-imports` boundary rule applies to a `.ts` file through the real
  `ts/eslint.config.js`. Run the red-first of SMA-725 § 6.3 step 2 again on the moved row.
- `ts/packages/paigasus-next-config/src/eslint.mjs`: remove the rule
  `no-single-field-prn-accessor`, the `kernelAccessorRules` export and any helper that only the
  rule uses.
- `ts/eslint.config.js`: remove the import and the `...kernelAccessorRules` spread.
- Delete `tests/kernel-accessor-rules.test.ts` and `tests/no-single-field-prn-accessor.test.ts`. If
  a structural test elsewhere counts rule blocks or plugin rules, update it.
- `ts/CLAUDE.md`: remove lines 118-121 (the rule paragraph). Line 122 starts the
  `@paigasus/kernel` WASM bullet, which stays.

### 7.5 Comments that become stale

Covered above: `src/index.ts` and `src/wasm.ts` lines 24-27, `committed-wasm.test.ts:41`, the
delegation guard lines 15-16. The § 8 grep finds any other.

### 7.6 Release (D4)

- The binding crates are `publish = false`. release-plz never versions them. The npm and PyPI
  publish steps run only when `paigasus-kernel` releases (`release.yml:1052`, `:1099`, `:1133`).
  release-plz assigns a commit to a crate by the crate's path.
- So PR 1 changes one doc comment in the kernel crate:
  `rs/crates/libs/paigasus-kernel/src/wire.rs:14-19`, the doc of `prn_parse_fields`. The new text
  adds that this function is the one PRN read path of the TS/JS bindings, through `prnParse` in
  `@paigasus/kernel`, and that the single-field functions exist only in the Python binding.
- The PR title carries the `!`, for example
  `feat(rs)!: remove the six single-field PRN accessors from the TS and JS bindings (SMA-742)`.
  `main` squash-merges. The PR title becomes the subject (`squash_merge_commit_title` is
  `COMMIT_OR_PR_TITLE`), and the subject decides type, scope and `!`. The squash body holds the
  branch commit messages (`COMMIT_MESSAGES`). A branch commit must therefore not carry a
  `BREAKING CHANGE:` footer unless the PR title also carries the `!`.
- PR 1 must not touch a file in `paigasus-proto` (D5).
- Measure before the push: run a local `release-plz update` on a scratch branch with no upstream
  (`.github/CLAUDE.md:40-45`), with the squash subject as the commit. Record which crates move and
  to which version. The expected result is `paigasus-kernel` 0.3.0 → 0.4.0 and no other crate. If
  the result differs, stop and report.
- Rollback: after an npm publish, the only rollback is a new release that restores the exports.
  npm allows an unpublish only within 72 hours. If a `deps/wasm-bindgen-lockstep` bot PR is open at
  the merge, run that workflow again, because its artifacts still have the six names.

### 7.7 PR 2: the proto comment (D5)

- Branch `feature/sma-742-actor-proto-comment`, PR title `docs(contracts): …`. It does not release.
  Rule C1 carries the comment into the next proto release.
- New text for the sentence at `actor.proto:15-17`: "the resource-type segment is readable in every
  language: `prnParse(prn)` returns it as `resourceType` when `ok` is true (TS/JS),
  `Prn::resource_type()` returns it (Rust), and `prn_resource_type` returns it (Python), so
  branching on kind does not require a duplicated field." The builder may reflow it.
- Run `buf format -w`, then `contracts:generate`. Commit the three regenerated copies:
  `rs/crates/libs/paigasus-proto/src/generated/paigasus/common/v1/paigasus.common.v1.rs`,
  `ts/packages/paigasus-proto/src/generated/paigasus/common/v1/actor_pb.ts` and
  `py/packages/paigasus-proto/src/paigasus_proto/generated/paigasus/common/v1/__init__.py`. Run
  `git status` after the codegen: a BSR rate limit can delete a generated file while the task looks
  successful.
- PR 2 does not depend on PR 1. It can merge in either order.

## 8. Verification (PR 1)

- `moon run paigasus-kernel-ts:test paigasus-kernel-ts:typecheck paigasus-console-core-ts:test
  paigasus-console-core-ts:typecheck paigasus-next-config-ts:test paigasus-next-config-ts:typecheck`,
  then `ts:lint` and `ts:fmt`.
- `cargo fmt --check`, `cargo clippy --workspace -- -D warnings` and `cargo nextest run --workspace`
  in `rs/`.
- The G4 mutations (§ 7.3) and the moved boundary row red-first (§ 7.4), with their red output
  recorded.
- `git grep` for the six camelCase names. Only the spec documents, the G4 test and the Python
  binding paths may match. In PR 1 the `actor.proto` copies still match; PR 2 removes them.
- The `release-plz update` measurement (§ 7.6).
- The full gate graph from the root `CLAUDE.md` before the push, with the bash split that file
  describes.

## 9. Known limits

- L1. TS2305 does not cover a `.mjs` or `.js` file, because nothing type-checks them.
  `wasm-probe.mjs` is one. A call there fails at runtime instead.
- L2. A namespace use (`k.prnService`) gives TS2339, not TS2305. The G4 test checks named imports
  only.
- L3. The Python binding keeps the six (SMA-673 Q1).

## 10. Left to the builder

- The exact code of the `wasm-probe.mjs` change (§ 7.3).
- Whether the regenerated wasm binary drops other intrinsics (§ 7.2). Follow the measurement.
- The exact wording of the `wire.rs` doc (§ 7.6) and of the proto comment (§ 7.7).
- The order of commits, if each commit stays green.

## 11. Spec challenge (2026-11-29)

Verdict: NEEDS REWORK. One BLOCKER, four MAJOR, nine MINOR, four questions. The coordinator checked
the BLOCKER against the code (`publish = false` on both binding crates, the `kernel_release` gate
in `release.yml`, the squash-merge settings) before it folded it in.

Folded in:

- BLOCKER: § 7.6 did not release npm. Sven decided D4 (ship now as 0.4.0 through a kernel doc
  change and a `!` PR title).
- MAJOR: the proto comment has a third (Python) generated copy. MAJOR: a `!` title would release
  the proto family as breaking. Sven decided D5 (separate PR); § 7.7 names all three copies.
- MAJOR: the G4 test could not be built as written. § 7.3 now uses the language service per module,
  a runtime napi check, and one mutation per module.
- MAJOR: the boundary row in `kernel-accessor-rules.test.ts` moves before the delete (§ 7.4).
- MINOR, folded: `committed-napi-glue.test.ts` has no name list; the Moon ids, typecheck targets and
  reinstall; the proto comment facts; the stale comments; the second reason of the delegation
  guard; the probe in G3; the D2 limits (§ 9); the `ts/CLAUDE.md` line range; a rollback note; the
  `toThrow` check.
- QUESTIONS: answered by D4, D5, the measured squash settings, and the G4 design.

Not acted on: none.
