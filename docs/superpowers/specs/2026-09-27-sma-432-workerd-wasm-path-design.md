# SMA-432: a verified workerd path for `@paigasus/kernel`

- Linear: SMA-432 (project "Paigasus Polyglot", milestone "Frontend", priority Low, labels
  `area:ffi`, Feature)
- Related: SMA-427 (the wasm binding), SMA-634 and ADR-0022 (`.` is the wasm entry; the five
  committed wasm artifacts), SMA-579 (the wasm release staging), SMA-435 (`wasm-opt`), SMA-536 and
  its A12/A13 gates, SMA-742 (seven FFI functions remain), ADR-0005 (kernel once)
- Status: **APPROVED by Sven on 2026-12-30.** Drafted 2026-09-27, parked 2026-10-04, un-parked 2026-12-30.
  Revised on 2026-12-30 against `main` `af3eaeb6d`. §12 holds the history. The parked version is in
  git at `507a5b47e`.

## 1. Intent

**The problem.** `@paigasus/wasm` ships the `wasm-pack --target bundler` glue:

```js
import * as wasm from "./paigasus_wasm_bg.wasm";
import { __wbg_set_wasm } from "./paigasus_wasm_bg.js";

__wbg_set_wasm(wasm);
wasm.__wbindgen_start();
```

This glue expects the ESM integration of wasm: the import gives the instance exports. In
`workerd`, a `.wasm` import gives a `WebAssembly.Module` as the default export. So a Cloudflare
Worker that imports the kernel does not start. This is now measured (§4, S1).

**The result that we want.** A Cloudflare Worker can import `@paigasus/kernel`, or the published
`@paigasus/wasm/workerd-entry.js`, and call it synchronously. A test in CI proves this on the real
`workerd` binary.

**The target consumer** is a plain Cloudflare Worker that wrangler or `@cloudflare/vite-plugin`
bundles. No such consumer exists in this repository today. Sven chose on 2026-12-30 to build the
path now, with that fact known.

**Non-goals.** See §10.

## 2. Decisions that Sven made (2026-12-30)

| # | Question | Answer |
|---|---|---|
| Q1 | Status of `@paigasus/wasm/workerd-entry.js` | A supported public entry under semver. No `exports` map on `@paigasus/wasm`. |
| Q3 | Scope and the `miniflare` dev dependency | The full scope: glue, condition, and a CI smoke test in a private package. |
| Q6 | The ADR text | Claude drafts it (§11). After approval at Gate 1, Claude writes it to Notion before the plan starts. |

The spike (§4) closed the other questions. Q4: the surface stays synchronous. Q5: S1 failed as
expected, so the work is necessary. Q2 (`edge-light`, OpenNext) stays out of scope.

## 3. Acceptance criteria

1. A resolver that uses the `workerd` condition gets `src/workerd.ts` for `@paigasus/kernel`. Every
   other resolver gets `src/wasm.ts`, as today. `./napi` does not change.
2. The workerd entry has exactly the surface of `src/wasm.ts`: `sum`, `prnCanonicalize`,
   `prnBuild`, `mintUuid7`, `prnCedarEntityType`, `prnCedarEntityId`, `prnParse()`, `mint()` and the
   type `PrnParseResult`. A compile-time guard fails `tsc` if the two surfaces differ.
3. The surface is synchronous. A consumer does not call `await init()`.
4. A test runs the kernel in a real `workerd` process. It replays all six parity corpora, checks
   the error paths, and calls `mint()`. It runs in CI on Linux.
5. The test proves which entry the bundler selected. It fails when the `workerd` key is absent.
6. The published `@paigasus/wasm` tarball holds `workerd-entry.js` and `workerd-entry.d.ts`. The
   release workflow asserts this. A README in the package documents the entry.
7. SMA-634 check 4 (installed copy equals committed copy) covers the two new files.
8. The three consoles do not change in behavior. Their image build does not install `miniflare` or
   `workerd`.
9. The ADR-0005 and ADR-0022 notes (§11) are in Notion before the plan starts.

## 4. Spike results (2026-12-30)

The spike ran in a scratch directory outside the repository, on macOS arm64. Versions: Node
26.13.1, pnpm 12.23.0, vite 8.4.6, `workerd` 1.20261217.1, `miniflare` 5.20261217.1, wrangler
4.177.0, `@cloudflare/vite-plugin` 2.2.3, the committed wasm-bindgen 0.2.130 artifacts.

| # | Question | Result |
|---|---|---|
| S1 | Does the current glue fail on `workerd`? | **Yes.** The Worker does not start: `TypeError: wasm.__wbindgen_start is not a function`. The flag `new_module_registry` gives the same error. |
| S2 | Does synchronous instantiation at module scope work? | **Yes.** The glue in §5.1 returned correct values and correct errors (`wrong-field-count`, `bad-rand-hex`). |
| S3 | Does `miniflare` install under the repository's real pnpm settings? | **Yes, with one new entry.** Without it, pnpm stops with `ERR_PNPM_IGNORED_BUILDS: workerd`. With `workerd: false`, the install passes and `workerd` runs: the binary comes from a per-platform optional package. The security overrides do not break it. `osv-scanner` found no issue in the scratch lockfile (146 packages). |
| S4 | Does Vite 8 bundle the kernel for `workerd`? | **Yes**, with the condition list in §7.2 and a small `resolveId` plugin that makes the `.wasm` import external. |
| S5 | Do the Cloudflare toolchains select the entry? | **Yes, both.** wrangler and `@cloudflare/vite-plugin` selected `src/workerd.ts` through the `workerd` condition, emitted the `.wasm`, and the bundles ran. |

Five more results change the design:

- **The negative control for `__wbindgen_start()` does not bite at runtime.** With the call
  removed, all values and errors were still correct. Only a static test can hold that line (N2).
- **`sideEffects` is necessary.** Without the new entry in that list, Vite removed the
  instantiation. The Worker then answered 500: `Cannot read properties of undefined`.
- **`miniflare` 5 has a new constructor shape.** The old flat options fail validation. The package
  exports `convertV4MiniflareOptions`. The plan uses the native version 5 shape (`workers[].config`
  with a `manifest`) if its types are sufficient, and the converter if they are not.

- **The published path works.** A Worker imported `@paigasus/wasm/workerd-entry.js` from a real
  `npm pack` tarball. wrangler bundled it, and it ran. Its types resolve under `bundler` and
  `nodenext` module resolution.
- **Random values are refused at module scope** on `workerd` ("Disallowed operation called within
  global scope"). So `mint()` fails there. **Miniflare also fetches a `cf.json` file at start** and
  writes it to `node_modules/.mf`, unless `cf` is `false`.

**Cost.** The `workerd` binary for macOS arm64 is a 42 MB download and 142 MB on disk. The first
start took about 1.5 s. The Linux values are not measured.

## 5. Design

### 5.1 The glue: `rs/crates/bindings/paigasus-wasm/workerd-entry.js` (new, hand-written)

```js
// SPDX-License-Identifier: Apache-2.0
import * as bg from './paigasus_wasm_bg.js';
import module from './paigasus_wasm_bg.wasm';

const instance = new WebAssembly.Instance(module, { './paigasus_wasm_bg.js': bg });
bg.__wbg_set_wasm(instance.exports);
instance.exports.__wbindgen_start();

export {
  mintUuid7, prnBuild, prnCanonicalize, prnCedarEntityId, prnCedarEntityType, prnParseFields, sum,
} from './paigasus_wasm_bg.js';
```

It uses the committed binary and the committed `paigasus_wasm_bg.js`. There is no second binary.
The export list equals the seven names in `paigasus_wasm.js`.

`workerd-entry.d.ts` has the SPDX header and one line: `export * from './paigasus_wasm.js';`.

The glue depends on three wasm-bindgen details:

| Detail | What detects a change |
|---|---|
| The binary imports only from the module name `./paigasus_wasm_bg.js` | `EXPECTED_IMPORTS` in `committed-wasm.test.ts`, and the workerd test |
| `paigasus_wasm_bg.js` exports `__wbg_set_wasm` | the workerd test |
| The generated export list | the static test (§7.3). `tsc` does not detect it, because the `.d.ts` re-exports the generated declarations. |

The name does not start with `paigasus_wasm`, because that prefix means "generated" in
`prebuild.yml`. No generator writes this file. ESLint and Prettier do not read `rs/`. The tests run
the content of the file, and this spec accepts that no lint covers it.

### 5.2 The kernel entry

`ts/packages/paigasus-kernel/src/workerd.ts` is `src/wasm.ts` with one different import source:
`@paigasus/wasm/workerd-entry.js`. `prnParse()` and `mint()` stay as short copies, as in the two
existing entries. The shared logic is already in `prn-parse.ts` and `mint-util.ts`.

```json
".": { "workerd": "./src/workerd.ts", "default": "./src/wasm.ts" },
"./napi": "./src/index.ts"
```

`_comment_exports` gets one more sentence about the `workerd` key.

The doc comment of `mint()` in `workerd.ts` tells the reader about two `workerd` rules: `Date.now()`
does not advance during a request, and `crypto.getRandomValues` is not permitted at module scope.
The second rule is measured (§4). The comment cites the Cloudflare documentation for the first
rule. A local `workerd` is not proof of the clock behavior of deployed Workers.

### 5.3 The type guard

`src/binding-parity.types.ts` gets one `Exact` check over the full module types
`typeof import('./wasm')` and `typeof import('./workerd')`. It also covers `mint` and `prnParse`,
and it fails on an extra export. `typeof import()` holds values only, so a second `Exact` check
compares the `PrnParseResult` type of the two modules.

### 5.4 The published package `@paigasus/wasm`

- `package.json`: add both files to `files`, and `"./workerd-entry.js"` to `sideEffects`. Do not add
  an `exports` map.
- `README.md` (new; the package has none). It has a bundler example, a `workerd` example that
  imports `@paigasus/wasm/workerd-entry.js`, and the semver statement: this path is a supported
  entry. npm always packs a README, so `files` does not name it.
- `.github/workflows/prebuild.yml`, step "Stage the wasm distribution for upload": copy the two
  files and `README.md` from the crate root into `wasm-dist/`, with a `test -s` for each. The step
  copies `package.json` from the crate root in the same way.
- `.github/workflows/release.yml`, step "Assert the wasm tarball carries its binary": the packed
  file set must also hold the two files and `README.md`.
- `prebuild.yml`, step "Verify the staged wasm distribution": the same `npm pack --dry-run --json`
  assertion over `wasm-dist/`. The release step runs after the node packages are public, and never
  on a PR. This earlier check finds a wrong `files` list before any publish.
- `prebuild.yml`, `pull_request` paths: add the wasm `package.json`, `README.md`,
  `workerd-entry.js` and `workerd-entry.d.ts`. Without them, a later PR that changes only these
  files skips the staging.

### 5.5 Gates that derive inputs from the `files` list

`ci/affected-graph/cargo_moon_parity.py` reads the wasm `files` list. So the two `files` entries
make these edits necessary:

- **A13:** `workerd-entry.js` becomes a required input of each vitest task that has
  `@paigasus/wasm` in its closure: `paigasus-kernel-ts:test`, `paigasus-console-core-ts:test`, the
  `test` task of the three consoles, `paigasus-console-core-ts:test-e2e` (it runs vitest), and the
  new smoke `test`.
- **A12:** `workerd-entry.d.ts` becomes a required input of each `tsc` task with that closure: the
  kernel's `build` and `typecheck`, console-core's `build` and `typecheck`, each console's
  `typecheck`, and the smoke package's `tsc` tasks.
- The console `build` tasks and the consoles' own `test-e2e` tasks also list the five artifacts, by
  convention. Do NOT add the two files there. No gate requires it, Next cannot select the files, and
  each edit of the glue would then run three Next builds and the browser tests.
- Add the smoke `test` to `REQUIRED_VITEST_TASKS` and one smoke `tsc` task to `REQUIRED_TSC_TASKS`
  in `cargo_moon_parity.py`, so that the gate reds if the package leaves the graph.
- `ci/affected-graph/run.sh`: the cases that anchor on the wasm binary, `paigasus_wasm.d.ts`,
  `src/wasm.ts` and the napi files compare for strict equality. Add the smoke tasks to their
  expected sets. Add one `run_task_case_ci` case for `workerd-entry.js` and one for
  `workerd-entry.d.ts`.

These predictions come from the gate source. The plan runs the gate and follows its output if it
differs.

### 5.6 The smoke package: `ts/packages/paigasus-kernel-workerd-smoke` (new, private)

- `"private": true`, moon id `paigasus-kernel-workerd-smoke-ts`, layer `library`.
- `dependencies`: `@paigasus/kernel`. `devDependencies` (all `catalog:`): `miniflare`, `vite`,
  `vitest`, `typescript`, `@types/node`.
- It inherits `build`, `typecheck` and `test`. Its `tsc` tasks run
  `ts/scripts/check-installed-bindings.mjs` first (A12b), as the other packages in the closure do.
  Its inputs follow A12 and A13. They also name the six corpora, the binary and
  `paigasus_wasm_bg.js`.
- **`test` is overridden** with `pnpm exec vitest run`. The inherited command has
  `--passWithNoTests`, and a renamed test file would then give a green task with no test.
- **`tests/**/*` and `vitest.config.ts` are inputs of both `tsc` tasks** and are in the tsconfig
  `include`. The inherited inputs hold only `src/**/*`, and this package has no `src/`. The tsconfig
  needs types for `Response` and `crypto`; `paigasus-discovery/tsconfig.json` is the example.
- **No `dependsOn` and no `deps` on the kernel**, as in `paigasus-console-core/moon.yml`. An edge
  would compile Rust for this test and change three strict affected-graph cases.
- `.github/dependabot.yml`: `miniflare` gets its own group, as `@napi-rs/cli` has. A red `miniflare`
  bump then does not block the other JS updates.
- No application depends on it, so the console image build
  (`pnpm install --filter "@paigasus/${APP}..."`) does not install `workerd`.
- `ts/pnpm-workspace.yaml`: a catalog entry for `miniflare`, and `workerd: false` in `allowBuilds`
  with a comment that gives the S3 measurement.

### 5.7 Other files that name the five artifacts

- `ts/packages/paigasus-console-core/testing/installed-wasm.ts`: `FILES` gets the two files.
- `ts/Dockerfile`: the `COPY` gets the two files. Its comment says that the list equals `files`.
- `.gitattributes`: `eol=lf` for the two files, so that the published bytes do not depend on the
  host. Its header says that nobody resolves a conflict in these files by hand. That is wrong for
  the two hand-written files, so the header must exclude them.
- Comments that say "five": `.gitattributes`, the crate's `.gitignore`, `rs/CLAUDE.md`,
  `ts/CLAUDE.md`, the `moon.yml` of the kernel, console-core and the three consoles, and
  `docs/ops/RUNBOOK-containers.md`. Each must separate "five generated artifacts" from "two
  hand-written files".
- Comments that say "every condition" for `.`: the kernel's `vitest.config.ts`, `tsconfig.json`,
  `package.json` and `src/binding-parity.types.ts`, and `ts/CLAUDE.md`.
- `rs/CLAUDE.md`, wasm-bindgen runbook: "`workerd-entry.js` is hand-written. After a wasm-bindgen
  move, run the smoke package's `test` and the kernel's `test`. The lockstep updater's PR runs both
  in CI."

The lockstep updater (`wasm-lockstep.yml`, `lockstep_check.py`) does not change. It copies a fixed
file list and reads modified files only.

## 6. Approaches

**Where the wasm for `workerd` comes from**

- **A. Hand-written glue over the committed artifacts (selected).** Ten lines, no second binary, a
  synchronous surface. It depends on wasm-bindgen details, and tests detect a change.
- B. `wasm-pack --target web`. It has a public `initSync({ module })`. It adds a second committed
  binary, a second drift gate, a second `generate-wasm` output and a second release copy.
- C. Documentation only. No cost, but a Worker still cannot use the kernel. Sven did not select it.

**Where the condition lives**

- **A. `@paigasus/kernel` (selected).** It has an `exports` map already.
- B. `@paigasus/wasm`. A new `exports` map closes every deep path that it does not list. The
  consoles and `installed-wasm.ts` use such paths.

**How the test runs `workerd`**

- **A. `miniflare` with a Vite bundle, in a private package (selected).** Vite is in the graph
  already.
- B. `@cloudflare/vitest-pool-workers`. It replaces the vitest runner and couples us to its vitest
  range.
- C. wrangler. It brings a larger dependency tree. The spike used it one time (S5).

## 7. Tests

### 7.1 What changed from the parked design

The parked spec moved the replay out of `wasm-probe.mjs` into a shared module. This revision does
not. `prebuild.yml` runs `wasm-probe.mjs` on the release path, and the two surfaces differ
(`prnParseFields` there, `prnParse` here). The smoke package has its own replay over the public
API, and the corpora stay the one shared source. `wasm-probe.mjs` does not change.

### 7.2 The workerd smoke: `tests/workerd.test.ts` and `tests/worker/worker.ts`

1. **Bundle** the worker with Vite `build`: `configFile: false`, `write: false`, library mode, ESM.
   `resolve.conditions` is `['workerd', 'worker', 'browser', 'module', 'import', 'default']`. A
   `resolveId` plugin makes the `.wasm` import external as `./paigasus_wasm_bg.wasm`. An alias in
   this build (not in `vitest.config.ts`, A13) points `@paigasus/wasm/` to the crate directory,
   because the installed copy can be stale (SMA-420).
2. **Entry proof.** The chunk's module ids include `paigasus-kernel/src/workerd.ts` and
   `paigasus-wasm/workerd-entry.js`. They do not include `paigasus-kernel/src/wasm.ts` or
   `paigasus_wasm.js`.
3. **Run** the bundle and the committed binary in Miniflare, with port 0, `cf: false` (no network
   and no `.mf` directory) and the compatibility date `2026-10-01`. The date does not move with a
   `workerd` bump. Move it only for a reason.
4. **Replay.** The test reads the six corpora in Node and asserts that the vectors directory holds
   exactly those six files, so a new corpus fails the test. It posts the rows to the worker. The
   worker catches each throw per row, and returns the number of checked rows per corpus and a list
   of mismatches. The test asserts that each count equals the row count, that no corpus is empty,
   and that the mismatch list is empty.
5. **Error paths.** For each `prn_canonical` row with an `error_kind`, `prnCanonicalize` throws an
   `Error` with that message. `mintUuid7` with a malformed `rand_hex` throws `bad-rand-hex`.
6. **Mint.** `mint()` runs inside the request handler and matches the UUIDv7 pattern.
7. **Permanent self-test.** A second request sends one wrong row for each comparison that the worker
   makes, in all six corpora and in both error paths. Each comparison has a label. The test asserts
   the exact list of labels, so a branch that compares nothing fails the test.
8. `dispose()` runs in `afterAll`. The timeout is 60 s. The first start took 1.5 s locally.

### 7.3 The static test: `paigasus-kernel/tests/workerd-entry-exports.test.ts`

It runs in the kernel's `node` project. That project has an explicit `include` list, so add the file
to `vitest.config.ts`. An unlisted file does not run, and nothing fails. For the same reason, pin
the entry in console-core's `tests/unit/wasm-gate-wiring.test.ts`, beside `committed-wasm.test.ts`.

The test removes comments from the source first. It compares the export list of `workerd-entry.js` with the
list in the committed `paigasus_wasm.js`, as sets. It asserts that `workerd-entry.js` calls
`__wbg_set_wasm` and `__wbindgen_start` one time each, in that order. It fails if either list is empty.

### 7.4 Negative controls

Each control is a temporary edit. Remove the edit by hand, not with `git checkout --`. Run the full
set again after any fix.

| # | Edit | Expected failure |
|---|---|---|
| N1 | Remove the `workerd` key from the kernel `exports` | The entry proof fails (measured in the spike). |
| N2 | Remove `__wbindgen_start()` from the glue | Only the static test fails. The replay stays green (measured). |
| N3 | Remove one name from the glue's export list | The static test and the Vite build fail. |
| N4 | Add an extra export to `src/workerd.ts` | `tsc` fails in the type guard. |
| N5 | Remove `./workerd-entry.js` from `sideEffects` | The smoke fails (measured). |
| N6 | Remove the new `cp` from the prebuild step | `test -s` fails, in a local run of the step body. |
| N7 | Remove `workerd-entry.js` from `files` | The new prebuild assertion and the release assertion fail, in a local run with `npm pack --dry-run --json`. |
| N8 | Remove a `workerd-entry.js` input line from a `moon.yml` | `repo:affected-smoke` fails. |
| N9 | Remove the new test from the kernel's `include` list | `wasm-gate-wiring.test.ts` fails. |

## 8. Verification

- The kernel's `test`, `build` and `typecheck`; the smoke package's three tasks; console-core's
  `test` (check 4); the three consoles' `test` and `typecheck`; `ts:lint` and `ts:fmt`.
- The full `ci-targets` graph from the root `CLAUDE.md`, with its bash split for this Mac. The gates
  at risk are `repo:affected-smoke`, `repo:input-liveness`, `repo:osv` and `repo:actionlint`.
- `images.yml` and `prebuild.yml` run on the PR, because the lockfile changes. The prebuild stage
  step then runs the new copy. The `release.yml` assertion does not run on a PR, so N7 is its proof.
- AC8: install with the Dockerfile's `--filter` for one console in a scratch copy, and show that the
  tree has no `miniflare` and no `workerd`.
- Before the merge, repeat the tarball test of §4 with the final files.
- Use a `miniflare` version that is older than 24 hours.

## 9. Known limits and rollout

- CI proves the kernel on `workerd` through Miniflare and Vite. wrangler and the Cloudflare Vite
  plugin were measured one time by hand (S5). CI does not cover them.
- `miniflare` pins its own `sharp`, `undici` and `workerd`. Advisories in these packages can red
  `repo:osv` for a test-only dependency. Dependabot gets frequent `miniflare` releases to propose.
- Each full install of `ts/` gets the `workerd` binary (§4, Cost). This includes the wasm-lockstep
  container. The plan measures the Linux size.
- `publish-npm` runs a full `pnpm install` in a job that holds `id-token: write`. The `miniflare`
  tree joins that install. The `workerd` install script is blocked. The `sharp` copy that
  `miniflare` pins can run its script, because `sharp: true` exists already. This is accepted.
- **The merge does not cause a release.** release-plz moves the kernel family only for a change in
  the `paigasus-kernel` crate. So the new entry reaches npm with the next kernel release, and that
  changelog does not name it. The README is the documentation. This wait is accepted, because no
  consumer exists.
- **One time per machine:** `tsc` and check 4 use the installed copy of `@paigasus/wasm`. After the
  merge, run `rm -rf ts/node_modules && pnpm -C ts install`. The PR text says this.
- After the next release, `@paigasus/wasm/workerd-entry.js` is a public path. A rename or a removal
  is a breaking change.

## 10. Out of scope

- `edge-light`, the Vercel Edge runtime, and Next.js on Cloudflare (OpenNext). Next bundles the
  kernel with its own conditions, so that path needs its own spec.
- An async `init()`. S2 shows that it is not necessary.
- Publishing `@paigasus/kernel`. It stays blocked (`_comment_publish`).
- A lint scope for the files in `rs/crates/bindings/paigasus-wasm/`.

## 11. ADR text for Notion

**ADR-0005, section "Implementation status", one new bullet at the end:**

> - **2026-12-30 (SMA-432):** Decision: the deferred `workerd` path gets its own entry. Measured: the
>   `--target bundler` glue does not start on `workerd`, because a `.wasm` import gives a
>   `WebAssembly.Module` there and not the instance exports. `@paigasus/wasm` will ship a second,
>   hand-written entry, `workerd-entry.js`, over the same binary. It instantiates the module
>   synchronously, so the `await init()` fallback is not necessary. The entry is a supported public
>   path under semver. `@paigasus/kernel` will select it with the `workerd` export condition. A smoke
>   test will replay the parity corpora on the real `workerd` binary. Vercel Edge (`edge-light`) and
>   Next.js on Cloudflare are not covered.

After the merge, the ADR-0005 bullet gets the PR number and the present tense.

**ADR-0022, a new section before "Alternatives considered". The accepted text does not change:**

> ## Amendment (2026-12-30, SMA-432)
>
> The first decision bullet says that `.` is the wasm entry "under every export condition". With
> SMA-432, `.` gets two keys: `workerd` selects `src/workerd.ts`, and `default` selects `src/wasm.ts`. Both are
> the wasm binding, over the same committed binary, with the same surface. A type check and a test
> on `workerd` hold this. The purpose of the bullet does not change: no condition selects the napi
> entry, and no application in the monorepo uses the `workerd` condition today.

## 12. History

- **2026-09-27.** First draft. The spec-challenger verdict was APPROVE WITH CHANGES. All justified
  findings were folded.
- **2026-10-04.** Re-checked and parked, because no consumer existed.
- **2026-12-30.** Un-parked by Sven. The spike ran (§4), and a subagent checked every repository
  fact. Main changes: seven FFI functions, not thirteen (SMA-742); three consoles, not two; the
  A12/A13 inputs (§5.5) are new; the shared replay module is dropped (§7.1); N2 is a static control
  only; the README, the `.gitattributes` lines and the ADR text are new.
- **2026-12-30, second challenge.** Verdict: APPROVE WITH CHANGES. No blocker, six MAJOR, fourteen
  MINOR, three questions. All are folded. Two need a note: the release wait (M5) is recorded in §9
  and not changed, and the clock rule (m11) is cited and not measured.
