<!-- moon-diagnosis:ok -->
# SMA-432 workerd wasm path Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Cloudflare Worker can import `@paigasus/kernel` or `@paigasus/wasm/workerd-entry.js` and call it synchronously, and CI proves it on the real `workerd` binary.

**Architecture:** A hand-written glue file in the wasm crate directory instantiates the committed binary synchronously. `@paigasus/kernel` selects a second entry through the `workerd` export condition. A private package bundles a test Worker with Vite and runs it in Miniflare.

**Tech Stack:** wasm-bindgen glue (0.2.130, committed), TypeScript 6, Vite 8, vitest 5, Miniflare 5, Moon 2.6.6, pnpm 12.

**Spec:** `docs/superpowers/specs/2026-09-27-sma-432-workerd-wasm-path-design.md` (approved 2026-12-30). Read it with this plan.

## Global Constraints

- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-432`, branch `feature/sma-432-workerd-wasm-path`. Do not push.
- Start each shell with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- Commits: conventional, with a workspace scope, for example `feat(ts): … (SMA-432)`. Do not use `--no-verify`. End each message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Do NOT add an `exports` map to `@paigasus/wasm`. Do NOT add `await init()`.
- Do NOT change `paigasus_wasm*` (generated), `tests/wasm-probe.mjs`, or anything in `ci/wasm-lockstep/`.
- Do NOT add the new files to a console's `build` or `test-e2e` inputs (spec §5.5).
- The smoke package has no `dependsOn` and no `deps` on the kernel.
- Comments and documents: Simplified Technical English, and only facts that the spec or a run supports.
- Never install software on the host. Never read `.env*`, `*.pem` or `secrets/`.
- After an edit to a wasm crate `package.json` or a new file in its `files` list, the installed copy is stale. Repair: `rm -rf ts/node_modules && pnpm -C ts install`.

## Review Focus

Each line has a test in Task 2, Step 5.

1. A Worker sends a very long string (memory growth detaches the cached views): the next call still gives correct results.
2. A PRN holds non-ASCII text: the kernel returns an error kind, and the Worker does not crash.
3. A call throws, and the same isolate gets more requests: later calls are correct.
4. A Worker has an old `compatibility_date` (`2024-01-01`): it starts and gives the same results.
5. A bundler does not use the `workerd` condition: it still gets `src/wasm.ts`, as today.

## File map

| File | Responsibility | Task |
|---|---|---|
| `rs/crates/bindings/paigasus-wasm/workerd-entry.{js,d.ts}` | the glue and its types | 1 |
| `rs/crates/bindings/paigasus-wasm/package.json` | `files`, `sideEffects` | 1 |
| `ts/packages/paigasus-kernel/src/workerd.ts`, `package.json`, `src/binding-parity.types.ts` | entry, condition, type guard | 1 |
| `ts/packages/paigasus-kernel/tests/workerd-entry-exports.test.ts`, `vitest.config.ts`, `moon.yml` | static test and its wiring | 1 |
| `ts/packages/paigasus-kernel-workerd-smoke/**` | the workerd proof | 2 |
| `ts/pnpm-workspace.yaml`, `ts/pnpm-lock.yaml`, `.github/dependabot.yml` | the `miniflare` dependency | 2 |
| `ts/packages/paigasus-console-core/{moon.yml,testing/installed-wasm.ts,tests/unit/wasm-gate-wiring.test.ts}`, `ts/apps/*/moon.yml`, `ci/affected-graph/{cargo_moon_parity.py,run.sh}` | gates | 3 |
| `.github/workflows/{prebuild,release}.yml`, wasm `README.md`, `ts/Dockerfile`, `.gitattributes` | the release path | 4 |
| `rs/CLAUDE.md`, `ts/CLAUDE.md`, `docs/ops/RUNBOOK-containers.md`, comments | documentation | 5 |

---

### Task 1: The glue, the kernel entry and the static guards

**Interfaces:**
- Produces: `@paigasus/wasm/workerd-entry.js` with the exports `mintUuid7, prnBuild, prnCanonicalize, prnCedarEntityId, prnCedarEntityType, prnParseFields, sum`. `ts/packages/paigasus-kernel/src/workerd.ts` with the exact surface of `src/wasm.ts`.

- [ ] **Step 1: Write the failing static test** `ts/packages/paigasus-kernel/tests/workerd-entry-exports.test.ts`. It reads `workerd-entry.js` and `paigasus_wasm.js` from the crate directory as text. Helpers in the file: `stripComments(source: string): string` (block and line comments) and `exportedNames(source: string): string[]` (the names of the one `export { … } from './paigasus_wasm_bg.js'` list, either quote style, sorted; it throws if there is not exactly one list). Tests:

```ts
it('exports exactly the generated names', () => {
  expect(exportedNames(entry)).toEqual(exportedNames(generated));
  expect(exportedNames(entry).length).toBeGreaterThan(0);
});
it('initializes the glue one time, in order', () => {
  const calls = [...entry.matchAll(/(__wbg_set_wasm|__wbindgen_start)\s*\(/g)].map((m) => m[1]);
  expect(calls).toEqual(['__wbg_set_wasm', '__wbindgen_start']);
});
it('does not count a call inside a comment', () => {
  expect(stripComments('// a.__wbindgen_start();\n/* b.__wbg_set_wasm(x) */')).not.toMatch(/__wb/);
});
```

  `entry` and `generated` are the comment-stripped sources.

- [ ] **Step 2: Select the test.** Add `'tests/workerd-entry-exports.test.ts'` to the `node` project's `include` list in `vitest.config.ts`. Run `pnpm -C ts/packages/paigasus-kernel exec vitest run --project node tests/workerd-entry-exports.test.ts`. Expected: FAIL, `ENOENT … workerd-entry.js`.

- [ ] **Step 3: Create the glue.** `workerd-entry.js` is the exact text in spec §5.1, plus a short header comment: the file is hand-written, `generate-wasm` does not write it, and `workerd` gives a `WebAssembly.Module` for a `.wasm` import. `workerd-entry.d.ts` is the SPDX line and `export * from './paigasus_wasm.js';`. Run the test again. Expected: PASS (3 tests).

- [ ] **Step 4: Publish metadata.** In the wasm `package.json`, add both files to `files` and `"./workerd-entry.js"` to `sideEffects`. Then run `rm -rf ts/node_modules && pnpm -C ts install`. Run `node ts/scripts/check-installed-bindings.mjs`. Expected: exit 0. If the lockfile changes, commit it.

- [ ] **Step 5: Write the failing type guard** in `src/binding-parity.types.ts`:

```ts
type WasmEntry = typeof import('./wasm');
type WorkerdEntry = typeof import('./workerd');
const _workerdEntry: Exact<WasmEntry, WorkerdEntry> = true;
const _workerdPrnParseResult: Exact<import('./wasm').PrnParseResult, import('./workerd').PrnParseResult> = true;
void _workerdEntry;
void _workerdPrnParseResult;
```

  Run `pnpm -C ts/packages/paigasus-kernel exec tsc -p tsconfig.json --noEmit`. Expected: FAIL, `Cannot find module './workerd'`.

  `Exact` distributes over a union. For `PrnParseResult` (a union), it can give `true` for unequal unions or `boolean`. Test this: change one field name in a scratch copy of the type and confirm that `tsc` fails. If it does not fail, use a non-distributive check for these two lines: `type ExactWhole<A, B> = [A] extends [B] ? ([B] extends [A] ? true : never) : never;`.

- [ ] **Step 6: Create `src/workerd.ts`.** It is `src/wasm.ts` with the import source `@paigasus/wasm/workerd-entry.js`. The doc comment of `mint()` also states: call it inside a request handler, because `workerd` refuses `crypto.getRandomValues` at module scope (measured, SMA-432 spec §4); and in a deployed Worker `Date.now()` does not advance during a request, so ids from one request can share a millisecond (cite `https://developers.cloudflare.com/workers/reference/security-model/`; open the page with the web-fetch agent first, and correct the URL or the sentence if the page differs). Run `tsc` again. Expected: PASS.

- [ ] **Step 7: Add the condition.** In the kernel `package.json`: `".": { "workerd": "./src/workerd.ts", "default": "./src/wasm.ts" }`. In `_comment_exports`, replace "`.` is the WASM entry under every condition" with text that says: `.` is the wasm binding under every condition; `workerd` selects `src/workerd.ts` and every other condition selects `src/wasm.ts` (SMA-432). Correct the same claim in the comments of `vitest.config.ts`, `tsconfig.json` and `src/binding-parity.types.ts`.

- [ ] **Step 8: Task inputs.** In the kernel `moon.yml`: add `/rs/crates/bindings/paigasus-wasm/workerd-entry.d.ts` to `build` and `typecheck`, and both files to `test`, beside the existing artifact lines. Comment: two hand-written files, SMA-432.

- [ ] **Step 9: Verify.** Run `moon run paigasus-kernel-ts:typecheck paigasus-kernel-ts:test ts:lint ts:fmt`. Expected: all pass, and the `test` output lists `workerd-entry-exports.test.ts`.

- [ ] **Step 10: Commit** `feat(ts): add a workerd entry for the wasm kernel (SMA-432)`.

---

### Task 2: The workerd smoke package

**Files:** Create `ts/packages/paigasus-kernel-workerd-smoke/{package.json,moon.yml,tsconfig.json,vitest.config.ts,tests/workerd.test.ts,tests/worker/worker.ts,tests/worker/protocol.ts,tests/support/bundle.ts}`. Modify `ts/pnpm-workspace.yaml`, `ts/pnpm-lock.yaml`, `.github/dependabot.yml`.

**Interfaces:**
- Consumes: `@paigasus/kernel` from Task 1.
- Produces: Moon project `paigasus-kernel-workerd-smoke-ts` with the tasks `build`, `typecheck`, `test`.
- `protocol.ts` (types only, shared by the test and the worker):

```ts
export interface Corpora {
  sum: { a: number; b: number; expected: number }[];
  uuid7: { unix_ms: number; rand_hex: string; expected_uuid: string }[];
  prn_canonical: { input: string; error_kind: string; canonical: string | null }[];
  prn_cedar: { prn: string; entity_type: string; entity_id: string }[];
  prn_fields: { prn: string; service: string; region: string; org: string; resource_type: string; resource_id: string }[];
  prn_parse: { input: string; error_kind: string; service: string; region: string; org: string; resource_type: string; resource_id: string }[];
}
export interface ReplayRequest extends Corpora { bad_rand_hex: { rand_hex: string; error: string }[] }
export interface ReplayResponse { checked: Record<keyof ReplayRequest, number>; mismatches: string[]; mint: string }
```

- `bundle.ts`: `export async function bundleWorker(conditions: readonly string[]): Promise<{ code: string; moduleIds: string[] }>`

- [ ] **Step 1: Dependencies.** In `ts/pnpm-workspace.yaml` add the catalog entry `miniflare: ^5.20261217.1` and `workerd: false` in `allowBuilds`. The comment gives the S3 result: without the entry pnpm stops with `ERR_PNPM_IGNORED_BUILDS`; the binary comes from a per-platform optional package, so the script is not necessary. In `.github/dependabot.yml` add a group `miniflare` with the shape of the `napi-cli` group, and add `miniflare` to the `exclude-patterns` of `npm-minor-patch`.

- [ ] **Step 2: Package files.** `package.json`: name `@paigasus/kernel-workerd-smoke`, `version` `0.0.0`, `private: true`, `type: module`, `engines.node` `>=26`, licence Apache-2.0, `scripts.typecheck` as in the other packages, `dependencies` `@paigasus/kernel: workspace:*`, `devDependencies` (`catalog:`) `@types/node`, `miniflare`, `typescript`, `vite`, `vitest`. `tsconfig.json`: extends the base, `lib: ["DOM", "DOM.Iterable", "ES2022"]`, `types: ["node"]`, `noEmit`, `include: ["tests/**/*", "vitest.config.ts"]`. `vitest.config.ts`: `environment: 'node'`, `include: ['tests/**/*.test.ts']`, `testTimeout` and `hookTimeout` 60000, no alias. Run `pnpm -C ts install`. Expected: exit 0.

- [ ] **Step 3: `moon.yml`.** id `paigasus-kernel-workerd-smoke-ts`, layer `library`, language `typescript`, no `dependsOn`. A header comment gives the reason for the package (it keeps `workerd` out of the console images) and for the missing `dependsOn`.
  - `build` and `typecheck`: the script `node ../../../ts/scripts/check-installed-bindings.mjs && pnpm exec tsc -p tsconfig.json --noEmit`. Inputs (one YAML anchor): `tests/**/*`, `vitest.config.ts`, kernel `src/**/*` and `package.json`, the wasm `package.json`, `paigasus_wasm.d.ts`, `paigasus_wasm_bg.wasm.d.ts`, `workerd-entry.d.ts`, node-bindings `index.d.ts` and `package.json`, `/ts/scripts/check-installed-bindings.mjs`.
  - `test`: `command: 'pnpm exec vitest run'` (no `--passWithNoTests`, with a comment that says why). Inputs: `vitest.config.ts`, kernel `src/**/*`, `package.json` and `tsconfig.json`, the wasm `package.json`, `paigasus_wasm.js`, `paigasus_wasm_bg.js`, `paigasus_wasm_bg.wasm`, `workerd-entry.js`, node-bindings `index.js` and `package.json`, `/rs/crates/libs/paigasus-kernel-parity/vectors/**/*`.

- [ ] **Step 4: `bundle.ts`.** Vite `build` with `configFile: false`, `write: false`, `minify: false`, `target: 'esnext'`, `lib` (entry `worker.ts`, format `es`), `resolve.conditions` from the argument. The aliases `@paigasus/wasm/<file>` and bare `@paigasus/wasm` go to the crate directory (bare to `paigasus_wasm.js`), with a comment that cites SMA-420. A `pre` plugin's `resolveId` returns `{ id: './paigasus_wasm_bg.wasm', external: true }` for an id that ends in `.wasm`. The function throws if the result has no single entry chunk. The spike code `/private/tmp/claude-501/s/873180212921/scratchpad/s345/ts/packages/smoke/run.mjs` is a working example.

- [ ] **Step 5: Write the failing tests** in `workerd.test.ts`. Constants: `WORKERD_CONDITIONS = ['workerd', 'worker', 'browser', 'module', 'import', 'default']`, `COMPATIBILITY_DATE = '2026-10-01'`. `startWorker(date: string)` starts Miniflare with port 0, `cf: false`, the bundle as an ES module and the committed binary as a wasm module at `paigasus_wasm_bg.wasm`. Use the native Miniflare 5 option shape if its types permit it, else `convertV4MiniflareOptions`. Dispose of every instance in `afterAll`.

```ts
it('bundles the workerd entry', …)            // ids with the suffix paigasus-kernel/src/workerd.ts and paigasus-wasm/workerd-entry.js: present; paigasus-kernel/src/wasm.ts and paigasus-wasm/paigasus_wasm.js: absent
it('keeps the default entry without the condition', …) // same list without 'workerd': the opposite presence
it('knows every corpus', …)                    // readdirSync(vectors).sort() equals the six <name>.json names; each corpus has length > 0
it.each(['2024-01-01', COMPATIBILITY_DATE])('replays every corpus on workerd (%s)', …)
  // POST { ...corpora, bad_rand_hex: [{ rand_hex: 'zz', error: 'bad-rand-hex' }] }
  // mismatches toEqual []; checked[name] toBe corpora[name].length for all six; checked.bad_rand_hex toBe 1
  // mint toMatch /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
it('reports each wrong row', …)                // the request and the list below
it('survives memory growth, non-ASCII input and earlier errors', …)
  // request 1: two prn_parse rows with error_kind '' and empty fields. The inputs are
  // 'x'.repeat(2 * 1024 * 1024) and 'prn:pgs:iam:::user/ü€😀'. Assert status 200 and
  // mismatches toEqual ['prn_parse.ok#0', 'prn_parse.ok#1'] (the worker compared, and did not crash).
  // request 2, same instance: the full corpora. Assert mismatches toEqual [].
```

  The wrong rows (`P` = `prn:pgs:iam:::organization/0190a1e5-0000-7000-8000-000000000000`):

| Corpus | Row | Labels |
|---|---|---|
| `sum` | `1 + 1 = 3` | `sum#0` |
| `uuid7` | first corpus row with `expected_uuid: 'x'` | `uuid7#0` |
| `prn_canonical` | `P`, `''`, `'x'` / `'nonsense'`, `'x'`, `null` | `prn_canonical.canonicalize#0`, `prn_canonical.parse#1`, `prn_canonical.error#1` |
| `prn_cedar` | `P`, `'x'`, `'x'` | `prn_cedar.type#0`, `prn_cedar.id#0` |
| `prn_fields` | first corpus row with `service: 'gateway'` | `prn_fields.parse#0`, `prn_fields.build#0` |
| `prn_parse` | first corpus row with `service: 'x'` / `'nonsense'` with `error_kind: 'x'` | `prn_parse.ok#0`, `prn_parse.error#1` |
| `bad_rand_hex` | `'zz'`, `'x'` | `bad_rand_hex#0` |

  Assert `mismatches` equals exactly these twelve labels, in this order.

- [ ] **Step 6: Run** `pnpm -C ts/packages/paigasus-kernel-workerd-smoke exec vitest run`. Expected: FAIL, because `worker.ts` does not exist.

- [ ] **Step 7: Write `worker.ts`.** The `fetch` handler reads a `ReplayRequest`, replays each corpus through the public `@paigasus/kernel` API, and returns a `ReplayResponse`. `checked[name]` increments once for each row that the loop finishes. Each comparison runs in a `try`: a wrong value or an unexpected throw adds `<label>#<row index>`. Rules per row: `prn_canonical.parse` compares the error kind of `prnParse` (`''` when `ok`); then `canonicalize` for an empty `error_kind`, else `error` (`prnCanonicalize` must throw an `Error` whose `message` is `error_kind`). `prn_fields.parse` and `prn_parse.ok` compare all five fields; a result that is not `ok` is a mismatch of `ok`. `prn_parse.error` applies when `error_kind` is not empty. `mint()` runs one time in the handler.

- [ ] **Step 8: Run the tests again.** Expected: PASS (7 tests). Record the first-start time in the report.

- [ ] **Step 9: Verify.** Run `moon run paigasus-kernel-workerd-smoke-ts:build paigasus-kernel-workerd-smoke-ts:typecheck paigasus-kernel-workerd-smoke-ts:test ts:lint ts:fmt repo:osv`. Expected: all pass. `git status` shows no `.mf` directory and no bundle. If `repo:osv` reds on a `miniflare` dependency, stop and report. Do not add a waiver.

- [ ] **Step 10: Commit** `test(ts): run the wasm kernel on the real workerd binary (SMA-432)`.

---

### Task 3: The gates

**Interfaces:** Consumes the file names of Task 1 and the project id of Task 2.

- [ ] **Step 1: See the red.** Run `/bin/bash ci/affected-graph/run.sh`. Expected: FAIL in A12 and A13 for console-core and the consoles, and in the strict cases that now select the smoke tasks. Keep the output. If the red differs from spec §5.5, follow the gate and report the difference.

- [ ] **Step 2: Inputs.** Add beside the existing artifact lines:
  - `ts/packages/paigasus-console-core/moon.yml`: `workerd-entry.d.ts` in the `&upstreams` list; `workerd-entry.js` in `test-e2e`; both files in `test`, because check 4 hashes both.
  - each `ts/apps/*/moon.yml`: `workerd-entry.d.ts` in `typecheck`; both files in `test`. Not in `build`, not in `test-e2e`.
  - `paigasus-console-core-ts:test` also gets `/ts/packages/paigasus-kernel/tests/workerd-entry-exports.test.ts` (Step 4 reads it).

- [ ] **Step 3: Floors and cases.** In `cargo_moon_parity.py` add `paigasus-kernel-workerd-smoke-ts:test` to `REQUIRED_VITEST_TASKS` and `paigasus-kernel-workerd-smoke-ts:typecheck` to `REQUIRED_TSC_TASKS`. Update the unit tests of that file if they pin the lists. In `run.sh`, measure each changed expected set with `printf '%s\n' <path> | moon query tasks --affected` (parse the JSON, one target per `tasks[project][task]`), then add the smoke tasks to it. Add two cases with measured sets: `run_task_case_ci "workerd-glue->smoke" "rs/crates/bindings/paigasus-wasm/workerd-entry.js"` and `run_task_case_ci "workerd-typings->typecheck" "rs/crates/bindings/paigasus-wasm/workerd-entry.d.ts"`. No console `build` or console `test-e2e` may be in either set.

- [ ] **Step 4: Write the failing wiring pins.** In `wasm-gate-wiring.test.ts` add, beside the `committed-wasm.test.ts` pin, the same two tests for `tests/workerd-entry-exports.test.ts`. To see the red, remove the `include` entry of Task 1 temporarily, run the file, confirm the failure, and put the entry back by hand.

- [ ] **Step 5: Check 4.** In `testing/installed-wasm.ts` add `workerd-entry.js` and `workerd-entry.d.ts` to `FILES`. The comment says: the five generated artifacts and the two hand-written workerd files, so the list equals the package's `files`.

- [ ] **Step 6: Verify.** `/bin/bash ci/affected-graph/run.sh` passes. `moon run repo:input-liveness paigasus-console-core-ts:test paigasus-console-core-ts:typecheck iam-console-ts:typecheck gateway-console-ts:typecheck agents-console-ts:typecheck` passes.

- [ ] **Step 7: Commit** `ci(repo): key the typescript gates on the workerd entry (SMA-432)`.

---

### Task 4: The release path

Read `ci/actionlint/README.md` and `.github/CLAUDE.md` before the workflow edits.

- [ ] **Step 1: README.** Create `rs/crates/bindings/paigasus-wasm/README.md`: one line on the package; a bundler example (`import { prnCanonicalize } from '@paigasus/wasm'`); a Cloudflare Workers example (`import { prnCanonicalize } from '@paigasus/wasm/workerd-entry.js'`, called in a `fetch` handler, with a caught error whose `message` is the error kind); the statement that `@paigasus/wasm/workerd-entry.js` is a supported entry under semver; the statement that the default entry does not start on `workerd`; and "Vercel Edge is not supported".

- [ ] **Step 2: `prebuild.yml`.** In "Stage the wasm distribution for upload", copy `workerd-entry.js`, `workerd-entry.d.ts` and `README.md` from the crate root into `wasm-dist/`, each with a `test -s` and an `::error::` line in the existing form. In "Verify the staged wasm distribution", add the tarball assertion: `npm pack --dry-run --json` in `$dist`, and a Python check that the file set holds `paigasus_wasm_bg.wasm`, `workerd-entry.js`, `workerd-entry.d.ts` and `README.md`. Write the JSON to `$RUNNER_TEMP`, not into `$dist`. Add the wasm `package.json`, `README.md`, `workerd-entry.js` and `workerd-entry.d.ts` to the `pull_request` paths.

- [ ] **Step 3: `release.yml`.** Extend "Assert the wasm tarball carries its binary" to the same four names. The error lists the missing names. Rename the step to "Assert the wasm tarball carries its binary and the workerd entry", unless a gate or a document pins the old name (grep first; then update that place too).

- [ ] **Step 4: Prove the assertions.** In a scratch directory under the session scratchpad, run the bodies of the changed steps against a copy of the crate directory. Use the committed artifacts in place of `.wasmpack-release-out`. Expected: pass. Then run two controls: remove the new `cp` line (N6: the `test -s` fails), and remove `workerd-entry.js` from `files` (N7: both assertions fail). Put the output in the report.

- [ ] **Step 5: `ts/Dockerfile` and `.gitattributes`.** Add both files to the wasm `COPY`, and change its comment to seven files. In `.gitattributes` add `text eol=lf` lines without `linguist-generated` for both files, with the reason "the published bytes do not depend on the host". Limit the "never resolved by hand" rule to the five generated files.

- [ ] **Step 6: Verify.** `/opt/homebrew/bin/bash ci/actionlint/run.sh` passes (read its pipe preflight line first; if it reports a small pipe, report that there is no local verdict). `git check-attr eol rs/crates/bindings/paigasus-wasm/workerd-entry.js` prints `eol: lf`.

- [ ] **Step 7: Commit** `ci(repo): ship the workerd entry in the wasm package and assert the tarball (SMA-432)`.

---

### Task 5: Documentation and comments

- [ ] **Step 1: Runbook.** In the wasm-bindgen runbook of `rs/CLAUDE.md` add: "`workerd-entry.js` is hand-written. After a wasm-bindgen move, run `paigasus-kernel-workerd-smoke-ts:test` and `paigasus-kernel-ts:test`. The lockstep updater's PR runs both in CI."
- [ ] **Step 2: `ts/CLAUDE.md`.** Correct the `.` entry sentence (near line 122) as in Task 1 Step 7. Add one bullet for the smoke package: its purpose, no `dependsOn`, no `--passWithNoTests`, and `workerd: false`.
- [ ] **Step 3: "Five" comments.** `git grep -nE 'five|FIVE' -- ts rs .gitattributes docs/ops` and check each hit about the wasm artifacts. Where the text says that the five are all files of the package or all inputs, name the two hand-written files. Where it speaks of generated files (`generate-wasm`, the lockstep updater), do not change it. The crate's `.gitignore` header gets one sentence about the two hand-written files.
- [ ] **Step 4: Verify.** `moon run repo:affected-smoke repo:moon-diagnosis-exec` passes under `/bin/bash`, and `ts:fmt` passes. The root `CLAUDE.md` does not change.
- [ ] **Step 5: Commit** `docs(repo): document the workerd entry of the wasm kernel (SMA-432)`.

---

### Task 6: Proof and the full graph

No product code. The output is a report, and a commit only if a step finds a defect.

- [ ] **Step 1: Negative controls.** Run N1 to N9 from spec §7.4, one at a time. Undo each edit by hand, never with `git checkout --`. For N2, confirm that the replay stays green and only the static test fails. Record the failing test and its message for each. If a control does not bite as the table says, stop and report. After any fix, run all nine again.
- [ ] **Step 2: The published path.** `npm pack` the crate directory into the scratchpad, install the tarball in a new directory with wrangler, bundle a Worker that imports `@paigasus/wasm/workerd-entry.js`, and run the bundle in Miniflare. Expected: correct values and `wrong-field-count` for `prnCanonicalize('nonsense')`.
- [ ] **Step 3: AC8.** Copy `ts/` manifests and the bindings into the scratchpad, run `pnpm install --frozen-lockfile --filter "@paigasus/iam-console..."` with the Dockerfile's arguments, and show that `node_modules/.pnpm` has no `miniflare*` and no `workerd*` entry. If the filter selects no project, the check is empty: correct the filter first.
- [ ] **Step 4: Linux.** In a Linux container (Docker), run the smoke test one time. Record the start time and the installed size of `workerd`. If Docker is not available, say so; CI then gives the first Linux result.
- [ ] **Step 5: Full graph.** Run the `ci-targets` command of the root `CLAUDE.md`. Then run the gates that need the other bash directly, as that file describes. Copy `.moon/cache/ciReport.json` before any re-run of a failure. Expected: every gate has a pass, or a recorded host reason.
- [ ] **Step 6: Clean tree.** `git status --short` is empty, and `git diff origin/main --stat` matches the file map.
