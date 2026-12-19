# paigasus-core — `.github/`

<!-- Project memory. Claude Code loads this file only when it reads a file in
this directory, so it costs nothing in a session that stays out of .github/.
The root CLAUDE.md holds the repo-wide rules and the two gate-checked blocks. -->

## release-plz

- **The pin is 0.4.3 (SMA-814). Most `0.3.158` figures below are older measurements.** What was
  re-checked on 0.4.3: `release-plz update` on this repo proposes the same versions and writes the
  same files as 0.3.158 (`paigasus-kernel` 0.2.1 -> 0.3.0, `paigasus-proto` and
  `paigasus-proto-derive` 0.7.0 -> 0.8.0); the config schema only gained keys; the default tag
  name stays `<package>-v<version>`; `dependencies_update = false` is still honoured; the
  `release` and `release-pr` JSON shapes read the same in the 0.4.3 source. Two things changed.
  First, `release-plz release --forge` no longer defaults to `github`; it infers the forge from
  the remote URL. Second, since 0.3.162 a version group moves together even without
  `changelog_include`, so NC2 in `repo:release-parity` now reds on `G2-changelog`, not
  `G2-version`. NOT re-measured on 0.4.3: the `release --dry-run` empty-array result (M6) and a
  live `release-pr` or `release` run. Both need a forge. Re-take them on the first real release.
- `rs/release-plz.toml` declares releasability **per package**, never workspace-wide. A
  `[workspace] release = false` makes release-plz hard-error (`no public packages found`). The
  "dependencies changed" cascade is unconditional (read from the 0.3.158 source, not measured):
  a dependent of a bumped crate is bumped too, and `dependencies_update` does not control it. It
  reaches only the packages that release-plz processes. The fixture measurement that
  `rs/release-plz.toml` records used publishable crates: a crate neither in the version group nor
  touched by the commit was still bumped. A `publish = false` crate outside a group with a
  publishable head is not processed (M7, below), and release-plz tags only what it publishes
  (SMA-580, below). Per-package `release = false` removes a package from the proposal entirely;
  every non-family crate needs one explicitly. `paigasus-gateway` / `paigasus-iam` are versioned BY HAND (SMA-658, option
  V-a) and are at `0.1.0` as of this PR. `release = false` stays, and release-plz neither bumps
  nor tags them: `packages_to_process()` filters on Cargo's own `publish` field, and both crates
  sit in NO `version_group` (SMA-658 M7, measured on 0.3.158). The same filter applies inside a
  version group: release-plz 0.3.158 never writes the version of a Cargo `publish = false`
  crate, even when the group head is publishable (READ, `updater.rs:283-302`; MEASURED,
  SMA-685 M1/M1b). The kernel binding crates get their versions from `version-lockstep --write`
  instead. The earlier claim that `version_group` writes them was wrong. What `publish = false`
  always excludes is tagging and publishing.
  `env!("CARGO_PKG_VERSION")` still feeds `ServiceInfo`, and ADR-0020 skew reporting is still
  parked on that value (SMA-505 R7).
- **A local `release-plz` measurement needs a branch with no upstream, or an upstream with the
  same branch name (READ).** release-plz checks out the upstream's branch name in its temporary
  copy (READ, `git_cmd/src/lib.rs:44-60, 177-179`). A scratch branch `m2` that tracks
  `origin/main` makes it walk `main` instead, which lacks the scratch commit (MEASURED, SMA-685
  M2). release-plz then reports `already up to date`. `git branch -u origin/main` sets this
  upstream. CI is not affected (INFERRED): `main` tracks `origin/main`.
- `dependencies_update` is `false` since SMA-680. `true` runs a full `cargo update` in the release
  PR. That made the committed wasm glue stale on v0.2.0. Before SMA-684 it also ran unreviewed
  third-party build scripts in the stamp step, which holds a write-capable token. Since SMA-684
  that step compiles nothing, so the wasm glue reason alone keeps the key `false`. `false` runs
  `cargo update --workspace`. The reasons and the source lines are in the key's comment.
- release-plz's `release_pr()` does all its work in a **tempdir copy** (`copy_to_temp_dir`,
  measured against the pinned 0.3.158) — it never touches the local working tree or `HEAD`. This
  nearly shipped a direct push to `main`: deriving the push target with `git rev-parse
  --abbrev-ref HEAD` after `release-plz release-pr` still reads `main`, so `git push origin
  "HEAD:$BRANCH"` becomes an unreviewed push to protected `main` (the `Protect main` ruleset has
  no `pull_request` rule and a `bypass_actors` entry for admin). Always derive the branch from
  `release-plz release-pr --output json`'s `.prs[0].head_branch`; the `prs` array is empty
  whenever no release is needed — see the next entry.
- release-plz's version baseline is the **crates.io registry**, not git tags (no `git_only` is
  set in `rs/release-plz.toml`). Measured on this repo at the `0.1.0` floor: it logs `WARN
  Package 'paigasus-kernel@*.*.*' not found`, then proposes `next version is 0.1.0` — the
  manifest version, no bump. Measured live on 2026-08-28: it still OPENS a PR (`chore: release
  v0.1.0`) listing all three packages — "empty" means it proposes no version CHANGE, not that no
  PR appears — so "the release PR is the acceptance evidence" does not hold for the first run. The real hazard here is name
  squatting — release-plz performs a crates.io lookup for every workspace member name, so a
  squatted name silently becomes the comparison baseline — not a runaway version proposal.
- **Standing rule: release-plz tags only what it PUBLISHES. `release = true` does not get a
  `publish = false` crate tagged, and (SMA-685) it does not keep it in the version group
  either.**
  release-plz owns every tag it cuts (`<package>-v<version>`, its default), but it **only tags what
  it PUBLISHES**. MEASURED on the first live release (SMA-580): three tags, not six. The three
  `publish = false` kernel-family binding crates were never mentioned in the `release` job log at
  all — not even as skipped — so `release = true` does NOT get it tagged. `rs/release-plz.toml`'s
  comment claimed otherwise and is corrected. Cosmetic: those crates' versions come from
  `version-lockstep --write` and are checked by `repo:version-lockstep`. `napi prepublish` always
  carries `--no-gh-release` — a flag its own `--help` does not list. Two invocations exist:
  the real publish in `release.yml`'s `publish-npm` job, with the requirement recorded in the
  comment directly above it; and the dry run in `prebuild.yml`'s `assemble` job.
  `ci/actionlint/release_guard.py`'s V5 asserts **both** carry it. That sentence used to be
  aspirational: V5 was inlined in `check_main`, which `main()` runs on `argv[0]` only, so every
  CALLED workflow — `prebuild.yml` included — got `check_called`, which had no V5 at all. It is
  now a shared helper invoked from both (SMA-579 fix round 3). Exactly two GitHub Releases land
  per release commit — the two family heads — not one per published package (SMA-579).
- `release-plz release` requires `publish = false` in `rs/release-plz.toml` for every package
  whose Cargo manifest already says so. An absent key reads as `publish = true` and hard-errors.
  This blocked `release-plz release` entirely and stayed invisible because `release-pr` never
  reaches that validation. Ten packages needed the key added. `release = false` stops the
  release-PR proposal; `publish = false` is what `release-plz release` itself checks — the two
  settings govern different phases, and neither substitutes for the other (SMA-579).
- `release-plz release --dry-run` creates **no** tags: `create_git_tag_and_release` is reachable
  only from the non-dry-run arm (`release_plz_core` 0.36.14, `release.rs:888` and `:959`) — but
  `get_git_client()` still runs unconditionally at `release.rs:543` (SMA-579 wording corrected
  SMA-603: this is not merely "requires a token" — it makes a LIVE authenticated
  `GET /repos/{owner}/{repo}/commits/{sha}/pulls` call, and dies 401 on a bad token).
  `git_release_enable = false` does not remove that call.
- **Standing rule: The reason the release job graph carries no dry-run plan stage is the
  empty-`releases` finding two entries below (SMA-603), not the derive-crate publish order
  described here.**
  The dry-run cannot pass until `paigasus-proto-derive` is published on crates.io: a per-package
  `cargo publish --dry-run` cannot resolve a workspace sibling absent from the index. This is
  true, and permanent, but it applies to the `proto` version group ONLY —
  `paigasus-kernel` is a publish group of one with no in-tree dependency, so its dry-run resolves
  fine — and it is no longer the operative reason the release job graph carries no dry-run-based
  `plan` stage; see the entry below (SMA-603) for the reason that generalizes. A live run is
  expected to work, since derive publishes before proto — which makes the first live release the
  first genuine test of that path (SMA-579).
- `release-plz release --dry-run --output json` prints `{"releases":[]}` at exit 0 **even when it
  would publish** (SMA-603, spec M6). Measured with only the `kernel` version group bumped:
  release-plz logged that it would publish `paigasus-kernel` and cut `paigasus-kernel-v0.1.1`,
  and still reported an empty array. The array records PERFORMED releases, and a dry run performs
  none — so it cannot distinguish "nothing to release" from "a release is pending", and reading
  it would silently skip every kernel-group release. `ci/release-plan/` replaces it: it decides
  on TAG EXISTENCE instead, the same thing release-plz itself short-circuits on before touching a
  registry or running cargo. This measurement (spec M6) is pinned to release-plz 0.3.158 and
  must be re-measured on a version bump. The derive-crate bullet above (spec M3) was measured
  against the same 0.3.158, but its validity turns on whether `paigasus-proto-derive` has been
  published, not on a release-plz version — do not read it as sharing this re-measure caveat.
- `release-plz release --output json` is `{"releases":[{package_name,prs,tag,version}]}` — key
  `releases`, field `package_name`. This is **not** `release-pr`'s `prs`/`package` shape. A
  package with Cargo `publish = false` never appears in `releases`, which is why any version
  assertion in `release.yml` binds to `paigasus-kernel` (SMA-579).
- **Rule R1 (SMA-716): every processed member of a version group sets `changelog_include` to
  exactly the other processed members.** "Processed" is Cargo-publishable or `git_only`. Without
  it, a member that moves only because of the group gets NO CHANGELOG section, and the release PR
  body quotes its old section (P1, release PR #306). The include is not transitive (READ,
  updater.rs:241-257), so name every member. Consequence (Q4): each member's section, and the
  `paigasus-proto` GitHub Release body, lists the whole group's commits. `repo:publish-metadata`
  Check 5 enforces R1. A new member: add it to the other members' lists in the same PR.
- **A crate releases only on a releasing commit (SMA-716, `release_commits`).** Releasing:
  `feat`/`fix`/`perf` with scope `rs`, `py`, `ts`, `contracts`, `deps` or no scope (one optional
  space after a comma in a scope list); any `!`; a `BREAKING CHANGE:` or `BREAKING-CHANGE:` footer
  line anywhere in the message. The type, scope, and `!` rules read only the subject line. The
  `BREAKING CHANGE:` footer releases a crate even with no releasing type or scope on the subject
  line. Consequences: **C1** a non-releasing change to shipped code rides along with the next
  releasing commit; **C2** the filter decides WHETHER, not the LEVEL, so `feat(ci)` on a crate
  path makes the next release minor; **C3** a new publishable crate first releases only after a
  releasing commit touches it; **C4** the "dependencies changed" cascade bypasses the filter;
  **C5** dependabot's `build(deps)` does not release, so a floor change needs a `fix(deps)`
  commit. The filter runs in `update` and `release-pr`, not in `release`.
- **A stale release PR can stay open (SMA-716, READ).** When no package needs an update,
  release-plz returns before it reads open PRs (`release_pr/mod.rs:152-175`). Close such a PR by
  hand; never merge it. Rollout check for SMA-716: after the merge, the next release PR must not
  list a crate whose only new commits are non-releasing. (#306 merged before SMA-716, so it
  still shipped kernel 0.1.1 for a comment-only change.) Rollback: remove the two keys.
- The fixture proof for both keys is `ci/release-parity/ecosystems/release-plz-filter.sh`
  (`repo:release-parity`); see the SMA-716 section of `ci/release-parity/README.md`.

## Publishing, wheels and version lockstep

- All three `repo:release-parity*` tasks run `ci/release-parity/run.sh --negative-control`
  before their real run, under an explicit `set -euo pipefail` (SMA-530). Each carries its
  own control because their *ecosystem-specific* `inputs` are distinct — a PR touching only
  a `.releaserc.json` selects `-ts` alone. They are not disjoint overall: all three also
  list `ci/release-parity/**/*` and `.prototools`, so an edit there schedules all three. Two pins guard it, both living in `ci/affected-graph/ci_targets.py`
  and both running inside `repo:affected-smoke`: `SELF_SCHEDULED_GATES` pins every
  self-scheduled gate's `moon.yml` invocation lines — `set -euo pipefail` included — for
  `input-liveness`, the three `release-parity*` tasks, `version-lockstep`,
  `publish-metadata`, `error-code-single-site`, `affected-smoke`, `actionlint`, (SMA-587)
  `http-extractor-envelope` and (SMA-593) `workflow-credentials` (whole
  lines, compared after stripping — reordering a flag or adding a trailing comment still
  reds it; a bare number here would only rot again as the registry grows, which is why this
  names its current membership instead), and `RELEASE_PARITY_SH_CALL_SITES` pins five discrete
  lines inside `run.sh` itself — the flag parse, the `NEGATIVE` guard, the assertion body,
  and both report arms — because pinning the span as one block left two MEASURED bypasses
  with different failure shapes: neutering the flag parse (dropping `NEGATIVE=1`) leaves
  `NEGATIVE` at its initialized 0, so the control branch is never entered and the invocation
  falls through to the real suite, which then just runs twice and proves nothing; gutting
  the assertion body (replacing the `check_case` call with a bare `ec=1`) never calls the
  harness at all yet still prints "reported red as expected" — a control that actively lies
  rather than one that merely no-ops. Those are the two bypasses closed by pinning five lines
  instead of one span, not an exhaustive list — see `ci/release-parity/README.md`'s
  Limitations section L5 for a residual (an inserted `NEGATIVE=0` before the guard, or all
  five lines parked in a never-executed heredoc) that survives all five pins, and why closing
  it generally is out of scope. That second pin is reachable only because
  `repo:affected-smoke` lists `ci/release-parity/**/*` in its `inputs` — do not remove it. A
  script-pinned gate needs either a `SELF_TASK_EXPECTED_GLOBS` entry or a reasoned
  `SELF_TASK_GLOBS_EXEMPT` one. Note a `moon.yml`-only edit does NOT select the
  `release-parity*` tasks (their own `script:` is not among their inputs), so a PR changing
  those blocks should also touch `ci/release-parity/**` if it wants CI to execute them.
  `repo:affected-smoke`'s OWN `moon.yml` block is the one member of that registry pinned
  twice over (SMA-572/SMA-573): its invocation lines are pinned here as above, but its
  `inputs` are deliberately NOT — those, and its invocation lines' ORDER, are pinned instead
  by check 8e in `ci/actionlint/run.sh`, a gate scheduled independently of
  `repo:affected-smoke` itself, since a pin living inside `ci_targets.py` would make that gate
  the sole judge of its own reachability; `repo:actionlint`'s own `inputs: ['**/*']` — the
  premise check 8e (and 8/8b/8c/8d) runs on every PR at all — is pinned the ordinary way, from
  `SELF_TASK_EXPECTED_GLOBS["actionlint"]` in `ci_targets.py`.
- `repo:version-lockstep` (`ci/version-lockstep/run.sh`) checks twenty sites across two
  lockstep families: thirteen kernel sites and seven proto sites. Each family carries one
  version across its own sites. The kernel family is `paigasus-kernel`, its three binding
  crates, and their `pyproject.toml` and `package.json` files. The proto family is
  `paigasus-proto` and `paigasus-proto-derive`. release-plz owns the Cargo `[package] version`
  of each group's publishable crates, and the `[workspace.dependencies]` version requirements
  (measured against 0.3.158). It does NOT write a Cargo `publish = false` crate (SMA-685).
- `--write` owns ten sites: five kernel non-Cargo sites, one proto pyproject site, three binding
  manifests, and the version literals of the napi glue `index.js` (SMA-684). The script checks
  all twenty sites, because a `version_group` fault could stop applying silently. Today that risk
  is real only for `paigasus-proto-derive`. Two sites drift silently without this check:
  `py/uv.lock` and the napi glue guards that the next paragraph describes.
  `repo:version-lockstep` checks only the member version strings in `py/uv.lock`. It does not
  check the rest of the lock. Since SMA-765 the kernel test runs `uv run --isolated`. Measured:
  after a version bump in a member pyproject.toml, `uv sync` rewrote `py/uv.lock`, and
  `uv run --isolated` did not.
  The 27 `bindingPackageVersion` guards in the committed napi glue (26 native, 1 WASI) drift
  because the codegen-drift gate covers only the three `**/generated` proto dirs. Since SMA-667,
  `paigasus-kernel-ts:test` (`tests/committed-napi-glue.test.ts`) also fails on stale guards.
- `--write` writes the napi guards with a text writer, not with `napi build` (SMA-684). The
  release-PR job compiles nothing, because every step of that job can read the App private key.
  The writer exits 2 when the napi guard format changes. `stamp_sites_self_test` runs it on the
  real `index.js`, so a napi bump PR that regenerates the glue reds `repo:version-lockstep`
  before a release. `release_guard.py` V18 holds the `release-pr` job to an allowlist of steps.
- `repo:version-lockstep` is script-pinned the same way the
  `release-parity*` tasks are — `SELF_SCHEDULED_GATES` pins its **four** `moon.yml` lines
  (`--self-test`, `--negative-control`, the real run, and `set -euo pipefail`; one more than the
  `release-parity*` tasks, which have no self-test invocation) — and takes the
  `SELF_TASK_EXPECTED_GLOBS` route through the
  pairing rule above, listing all eighteen of its `inputs` (seventeen literal paths and the glob
  `py/packages/*/pyproject.toml`, SMA-684), so it needs no
  `SELF_TASK_GLOBS_EXEMPT` entry (holding both would itself be reported).
- Any crate flipping `publish = true` must carry **its own `[lints.*]` table** and **its own
  `include` allowlist** — enforced by `repo:publish-metadata` Checks 1c/1d (SMA-577). Cargo
  inlines the resolved lint table into the published manifest and docs.rs builds published
  crates as the root package on nightly, where `--cap-lints allow` does NOT apply, so an
  inherited `warnings = "deny"` silently kills docs.rs builds on the first new rustc lint —
  months after the PR. 1d's membership is LITERAL: `include = ["**/*"]` is rejected, since it
  would "cover" README.md/LICENSE while reinstating the `moon.yml` leak Check 2b catches.
  Check 2 runs one `cargo publish --dry-run` per **publish group** (a connected component of
  the in-set dependency graph), NOT per package: a per-package dry-run of `paigasus-proto`
  exits 101 (`no matching package named 'paigasus-proto-derive'`) until the derive crate is on
  crates.io, while `-p paigasus-proto-derive -p paigasus-proto` exits 0. That combined form is
  registry-faithful, not a workspace shortcut — measured by breaking the derive crate's
  `include` and watching the run fail. Grouping keeps `paigasus-kernel` in a group of one so
  it retains its standalone assertion.
- `paigasus-py-bindings` ships to PyPI as **`cp312-abi3` wheels (six matrix legs, seven wheels)
  plus a source-verified sdist**, built by `.github/workflows/wheels.yml` (SMA-578) — a
  *reusable* workflow (`on: workflow_call`) that SMA-579's gated `release` job will consume. It
  must **never** declare `secrets:` or `id-token: write`: it carries a `pull_request` trigger, so
  a same-repo PR would receive the credential — `repo:workflow-credentials` asserts this, and it
  applies the same ban to EVERY `pull_request`/`pull_request_target`-triggered workflow, not to
  `wheels.yml` alone (SMA-593; it was `repo:publish-metadata`'s P-D6 until then). Four facts
  that cost a measurement each: (1) maturin injects the apple-darwin `-undefined dynamic_lookup`
  args **itself**, so an sdist builds on macOS without `rs/.cargo/config.toml` — that file exists
  for plain `cargo build`, as its own comment says, and the old "no sdist" rule rested on a false
  premise (measured on ONE host / maturin 1.9.6 / one target, natively — which is why the sdist
  is verified on three platforms rather than trusted); (2) maturin builds the sdist from `cargo
  package --list`, so the crate's **Cargo** `include` allowlist is what keeps `moon.yml` out —
  `[tool.maturin] include` is not needed for the Cargo allowlist (this is about the link flags
  only: since SMA-767 the sdist ships a strip-flag config through `[tool.maturin] include`), and Checks 1c/1d/2b/2c never reach this crate because it
  is `publish = false`, so the only assertion holding that allowlist honest lives in `wheels.yml`;
  (3) the sdist ships the **workspace** `Cargo.toml` verbatim, `[workspace.lints.rust] warnings =
  "deny"` included, and a consumer builds as the ROOT package where `--cap-lints allow` does NOT
  apply — so every sdist-shipped crate needs its own non-denying `[lints.rust]` table, the
  Check-1c rule extended past `publish = true`; (4) `pyo3`'s `abi3-py312` means one wheel per
  (OS, arch) covers CPython 3.12+, so the matrix never multiplies by Python version. maturin also
  relocates `pyproject.toml` to the sdist **root**, not the crate dir, so the sdist content
  assertions match on basename.
  The darwin steps of `wheels.yml` and `prebuild.yml` also assert `stroff mod 8 = 0` for the
  `LC_SYMTAB` string pool, because dyld on macOS 27 rejects a mis-aligned binary linked with SDK 27 (SMA-767; see
  `rs/CLAUDE.md`). A darwin-only step in each workflow sets `CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP=none`, so
  the host proc macros and build scripts of a `--target` build are not stripped either (SMA-767 R1).
  Measured on the merged `main` runs (wheels 43516091389, prebuild 43516091280) against the runs before
  (43304821010, 43304821032): every Linux binary is byte-identical, and the Windows binaries have the same
  size with 28 different bytes. The 28 bytes are link metadata, not code (follow-up sweep 2): the COFF
  `TimeDateStamp`, the same stamp in the CodeView, VC_FEATURE and POGO debug entries, and the 16-byte RSDS
  PDB GUID. No byte of `.text`, `.data`, `.pdata` or `.reloc` differs, and the PDB path and Age do not change.
  MSVC `link.exe` runs without `/Brepro` (the debug directory has no REPRO entry), so both values change
  on every link. Two builds of the same Rust source (3220c9ca, b670daea) differ in the same fields (24 bytes;
  the count depends on how many timestamp bytes are equal by chance). So a Windows diff of 24 to 28 bytes
  in these fields is normal. The debug directory and its RSDS record sit inside `.rdata`, so a
  `.rdata` diff that stays in those debug fields is metadata too. A diff anywhere else, in `.rdata`
  or in another section, is a real change. The darwin binaries grew by 36 KB to 41 KB. Each unstripped darwin binary
  holds 4 to 6 N_OSO paths, all of them `std` rlibs under `/Users/runner/.rustup/toolchains/` (spec §6).
- All four **Linux** wheel legs cross-compile with `--zig` — not only the musl ones, unlike
  `prebuild.yml`. `ubuntu-latest` ships glibc 2.39, so a *native* build tags `manylinux_2_39`,
  which almost nothing can install. The floor comes from **`--zig` together with
  `--compatibility`, both passed as FLAGS** (maturin's own `--help`: "`--zig` … Default to
  manylinux2014/manylinux_2_17 if you do not specify a `--compatibility`"). It does **not** come
  from cargo-zigbuild's decorated triple: maturin hands `--target` straight to `cargo metadata`,
  so `x86_64-unknown-linux-gnu.2.17` dies with `could not find specification for target` —
  measured, it failed both manylinux legs on this workflow's first CI run while the other ten
  jobs passed.
  Pass `--compatibility` explicitly so maturin's auditwheel **errors** instead of silently
  emitting a PyPI-rejected `linux_*` tag, and set `-C target-feature=-crt-static` on musl (the
  target defaults to a static CRT a cdylib cannot use). A wheel's **tag is not its binary**:
  assert the compressed tag *set* (split on `.` — `manylinux_2_17_x86_64.manylinux2014_x86_64` is
  ONE platform FIELD carrying TWO tags, so a cardinality check that counts fields as tags is
  wrong), and separately assert the binary via `otool -l`'s minimum-macOS on darwin and a
  max-`GLIBC_` symbol check on manylinux. An ELF-class check proves only the machine type and
  passes for a wheel that fails at import. **Only the `aarch64-apple-darwin` wheel and the macOS
  sdist path have been built locally.** The macOS / Windows / manylinux / musllinux tag sets, the
  `macosx_10_12` minimum-macOS value have all now been **MEASURED green on CI**. The GLIBC floor
  is per-arch and the two values legitimately differ: x86_64 tops out at **`GLIBC_2.14`** (its
  base is `GLIBC_2.2.5`; 2.14 is `memcpy`'s versioned symbol) while aarch64 reaches
  **`GLIBC_2.17`** — do not harmonise them. x86_64 was pinned at 2.17 on the first run and the
  assertion red with *"needs only [GLIBC_2.14] … safe, but re-pin"*, which is the intended
  behaviour: a wheel needing LESS than its `manylinux_2_17` tag promises is correct, since the
  tag declares a minimum platform. When one of these reds, read what the tool produced, confirm
  it is correct, and re-pin the constant — never loosen the comparison to an inequality.

## Workflow credentials and release guards

- `release.yml` authenticates with a **GitHub App installation token minted per run**
  (`actions/create-github-app-token`), never a stored secret: an installation token lives one
  hour, so it CANNOT be a repository secret, and the original `RELEASE_PLZ_TOKEN` shape could
  only ever have held a long-lived PAT (SMA-589). Three traps. The secret `PAIGASUS_BOT_APP_ID`
  holds the App's **Client ID**, not the numeric App ID — the NAME is the only stale thing about
  it, so do not "correct" it by storing the numeric id. The token must request
  `permission-contents: write` + `permission-pull-requests: write` **explicitly**: without the
  `permission-*` inputs it inherits every permission the installation holds, so granting the App
  an unrelated scope later silently widens it (zizmor `github-app`) — and because the requested
  set must actually be granted, an under-granted App reds at mint time rather than half-working
  later. And the preflight makes the whole job skip **green** when the App id is absent, so a
  broken token path is invisible in CI: the only proof is a real run on `main`.
- The `release-pr` environment has TWO consumers since SMA-693: the `release-pr` job of
  `release.yml` and the `propose` job of `wasm-lockstep.yml`. Both read `PAIGASUS_BOT_*` from it,
  and both rely on its main-only deployment branch policy as the credential boundary. Both workflows
  use that policy and those secrets. `release_guard.py` does not check
  `wasm-lockstep.yml`; `repo:wasm-lockstep` (`ci/wasm-lockstep/pin_check.py`) does.
- `release_guard.py`'s `UNGATED_JOBS` exempts a job from the GATING rule (V1) and from nothing
  else. V7 applies the publish detector to every member, because the exemption's premise is that
  the job cannot reach a registry — and `release-pr`, the only member, runs on every push to
  `main` with a `contents: write` App token. Measured before V7 existed: a `release-pr` job whose
  steps ran `cargo publish`, `npm publish` and `pypa/gh-action-pypi-publish` passed the guard at
  **exit 0**, while the same steps in any other job correctly exited 1. The detector's markers are
  REGEXES, not substrings, and the reason is one entry: `release-plz release` is a strict prefix
  of `release-plz release-pr`, which is exactly what the real job runs — a substring test reds the
  real repository, so the marker is bounded with `(?![-\w])` (SMA-579).
  V7 is NOT the last check: the roster has since grown through V8 to V12 (SMA-602), so read
  `ci/actionlint/release_guard.py`'s `^# V` comments rather than this entry alone.
- **The `release` job compiles nothing (SMA-735).** Its `Release` step runs
  `release-plz release --output json --no-verify`. release-plz passes the flag to every
  `cargo publish`, so cargo packages and uploads without a build (MEASURED, spec M2). The build
  moved to the `verify-crates` job. That job runs before `approve-release` and holds no secret.
  Its `permissions:` block is exactly `contents: read` (spec D8). It runs
  `bash ci/publish-metadata/run.sh --verify-publish-groups`, which is Check 0 and Check 2 only.
  `release_guard.py` V19 holds the `release` job to an allowlist and requires `--no-verify`.
  V20 holds `verify-crates` to the verify command. It refuses every secret and every `${{ }}`
  expression in that job. It refuses every `permissions:` value other than exactly
  `contents: read`. The job relies on the hosted runner image for bash, python3, git, a C
  toolchain and rustup (spec M1). The first hosted run proves it.
  V18, V19 and V20 are rows of one engine (`StepAllowlist`).
  Residuals (spec §7): the read token of `verify-crates` stays on the runner while the crates
  build. It can read only this public repository. The registry index can change between the
  verify build and the upload. In the merge-commit case release-plz publishes the release PR
  head, which `verify-crates` did not build. `publish-npm` still runs `pnpm install` while it
  holds `id-token: write`. No gate pins `rs/.cargo/config.toml` or `rs/rust-toolchain.toml`.
  Do not add `publish_no_verify` to `rs/release-plz.toml`: the CLI flag is the one V19 can see
  (spec D3).
- `release.yml` must never gain a `pull_request` or `pull_request_target` trigger (SMA-579).
- Each image releases through **its own chain** in `release.yml`: `images-build-<key>` →
  `approve-images-<key>` → `publish-images-<key>` → `tag-<key>`, for `iam`, `gateway`,
  `iam-console` and `gateway-console` (SMA-688), `agent-host` (SMA-911), and `agents-console`
  (SMA-799).
  `ci/images/chains.toml` is the one registry of the chain keys, their kind, version file,
  changelog and image names. The `agent-host` entry also sets `values_path`, because the agent
  host is no zone: `repo:helm-render` row 8a reads its image at `agentHost.image`.
  `release_plan.py`, `release_decision.py`, `helm_render.py` and `release_guard.py` read it.
  V16 asserts that `release.yml` and `CHAIN_APPROVALS` agree with it.
  `iam` is a string prefix of `iam-console`:
  a chain selects its jobs and artifacts by exact name, never by a prefix or a glob (V17).
  The chains are independent of the kernel chain and of each other, so a kernel-only release, an
  image-only release and a combined release all work, and a failed image chain does not stop the
  kernel release.

  `release_guard.py` V8 asserts that a publisher's job depends, in the job graph,
  on the approval job of ITS OWN chain — a kernel approval job never gates an image push job. All
  seven approval jobs (`approve-release`, `approve-images-iam`, `approve-images-gateway`,
  `approve-images-iam-console`, `approve-images-gateway-console`, `approve-images-agent-host`,
  `approve-images-agents-console`) share the one `release-approval` environment, though.
  GitHub approves a pending deployment by environment,
  not by job, so one human approval releases every chain that waits for approval in the same run.
  MEASURED on the first live release (run 35648073131, 2026-09-21): the run listed one pending
  deployment for the two waiting approval jobs, and one approval released both chains.
  V14 asserts the same job-graph rule for the CAPABILITY (`packages: write`, `id-token: write`,
  `attestations: write`, the `release-images` or `release-publish` environment, an App token with
  `contents: write`), so a publish with a tool no marker names still reds. V13 allows
  `DOCKERHUB_TOKEN` only in a job whose environment is `release-images`, compares environment names
  case-folded, and fails closed on an `environment:` built from an expression.
- **The first digest published under `:<version>` is final** (D10). A later run adopts it and
  discards its own build. A rebuild never reproduces a digest, because `chisel cut` resolves the
  live Ubuntu archive on every build, so "push the same digest again" is not available as a
  recovery. `:<major>.<minor>` and `:latest` move only forward, compared as numbers. `:<major>`
  moves the same way, but only once the service leaves `0.x` — a `0.x` release writes no
  `:<major>` tag at all.
- A person sets a service or console version **by hand**, in a normal pull request. The pull
  request adds a `CHANGELOG.md` section. It also updates the image tag in
  `charts/paigasus/values.yaml`. Row 8 of `repo:helm-render` fails when the tag differs.

  The chart `appVersion` does NOT move in that pull request. `repo:helm-render` row 8c requires the
  git tag `paigasus-<key>-v<appVersion>` for every chain, and a tag exists only after the release
  (SMA-696). Move `appVersion` in a later pull request, after every chain released the version.

  A console's version source is the `version` field of `ts/apps/<app>/package.json`
  (SMA-688 D1). The two service crates are `publish = false` and sit in no `version_group`, so
  `release-plz update` never sees them, and `git_only` hard-errors on the second release because
  each has an unpublished workspace dependency (MEASURED, SMA-658 M7). The same holds inside a
  version group (SMA-685). `ci/release-plan/release_plan.py
  --assert`, which `repo:actionlint` check 11 runs on every pull request, fails when a bumped
  service has no changelog section.
- **`gh api` on a 404 exits 1 AND prints GitHub's JSON error body on STDOUT.** `--jq` is not
  applied to the error body, and `2> /dev/null` does not hide it. MEASURED on the first live image
  release (run 35648073131): `existing="$(gh api …/git/ref/tags/<tag> --jq .object.sha 2> /dev/null
  || echo none)"` captured `{"message":"Not Found",…}none`, so both `tag-<svc>` jobs read a MISSING
  tag as a conflicting one and failed, after the images were already published. Never capture a
  `gh api` result with an `|| echo <default>` fallback. Branch on the exit status, and on a failure
  accept only the 404 body (`"status":"404"`) as "absent"; any other failure must stop the job.
  `release.yml`'s "Make the release tag" step is the worked example. A `git ls-remote --exit-code`
  probe, which the publish job uses, does not have this trap.
- Workflow steps are in the scope of the python-env token ban. A step runs the Python package
  manager only through `bash ci/python-env/run.sh <operation>`. The `sdist-verify` job has a sparse
  checkout of `ci/python-env/` only, so it can call the wrapper and nothing else from `ci/`. See
  `ci/python-env/README.md` and the A14 entry in `ci/affected-graph/README.md` (SMA-770).
