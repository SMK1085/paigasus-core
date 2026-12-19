# `repo` gate: Tailwind `@source` reachability (SMA-503 AC 3)

Asserts that a production `next build` of a given console app still emits the CSS that
`@paigasus/ui` contributes, and (SMA-511) the CSS that `@paigasus/app-shell` contributes. The
app is named on the command line (SMA-512); today there are three callers, `iam-console-ts:test`,
`gateway-console-ts:test` and `agents-console-ts:test`, each passing its own `--app`
(`ts/apps/iam-console`, `ts/apps/gateway-console` and `ts/apps/agents-console`). Three independent sentinels:

| Sentinel | Declared in | Proves |
|---|---|---|
| `--paigasus-ui-source-probe` | `ts/packages/paigasus-ui/src/components/table.tsx` | Tailwind SCANNED the package's source, i.e. the app's `@source` line still covers it |
| `--paigasus-token-probe` | `ts/packages/paigasus-ui/src/styles/tokens.css` | the app's `@import '@paigasus/ui/styles.css'` RESOLVED, i.e. the token layer reached the output |
| `--paigasus-app-shell-source-probe` | `ts/packages/paigasus-app-shell/src/shell/app-shell.tsx` | Tailwind SCANNED `@paigasus/app-shell`'s source, i.e. the app's second `@source` line still covers it |

Sentinel A alone is not enough: the `@import` can fail, the whole token layer can be absent,
and sentinel A still passes.

## Why this script lives at the repository root

**It must never move under any app directory, e.g. `ts/apps/iam-console/`.** Tailwind's
automatic scan root is the current working directory, and Moon runs `next build` from the
app's own directory. Tailwind extracts class candidates from any non-ignored text file. A
script placed there and containing the literal `[--paigasus-ui-source-probe:1]` would make
Tailwind generate that utility **from the script itself** — so the assertion would pass with
the `@source` line deleted. Excluding the script from its own "appears nowhere in the app"
check reopens the same hole from the other side.

## Invocation

`node ci/tailwind-source/run.mjs --app <repo-relative-app-dir>`. Run by each app's own
`test` task, which depends on `~:build`; today `iam-console-ts:test` passes
`--app ts/apps/iam-console`, `gateway-console-ts:test` passes
`--app ts/apps/gateway-console` and `agents-console-ts:test` passes
`--app ts/apps/agents-console`. Three modes, in order:

- `--self-test` — drives the verdict function over synthetic fixtures in a temporary
  directory, proving the assertions can both pass and fail.
- `--negative-control` — asserts the script reports red against CSS lacking the probes.
- `--app <repo-relative-app-dir>` — the real run, against `<app-dir>/.next`. A bare run with
  no flag is an error (exit 2): until SMA-512 this script checked `ts/apps/iam-console` by
  default, which would let a stale invocation in a second app's `moon.yml` silently re-check
  the first app and report green.

## Limitations

- **The three invocation lines ARE pinned, but the task's execution is not.** SMA-512 added
  `check_tailwind_guard_invocations` to `ci/affected-graph/ci_targets.py`: it derives all three
  lines from the app name via `_expected_tailwind_lines(app)` and matches them against that app's
  **resolved `test` script**, so deleting the `--negative-control` line — or pointing `--app` at
  another app's directory — reds `repo:affected-smoke`. (`check_self_scheduled_coverage` still
  scans `repo:*` tasks only and does not reach this one; the new check is what covers it.)
  What remains unpinned is whether the `test` task **runs**: an app whose `test` is deselected or
  excluded from CI carries the correct lines while the guard never executes. The per-app
  `ui->console` strict-equality cases in `ci/affected-graph/run.sh` are what close that half, and
  they are hand-baselined per app. The alternative — a new `repo:*` gate running a full
  `next build` on every affected pull request — was judged too expensive.
- **Coverage is per-consumer.** A green here says nothing about a second zone app. Every new
  app needs its own `@source` line and its own invocation of this script, naming itself with
  `--app`.
- The guard checks ONE app per invocation, named by `--app`. Nothing in this script proves every
  app invokes it. That liveness assertion lives in `ci/affected-graph/ci_targets.py` and runs
  inside `repo:affected-smoke` (SMA-512 spec § 8.2).
- The script proves the CSS was EMITTED. It does not prove the page references it.
- **A cache-hit build can leave a stale CSS chunk that satisfies the sentinels.** `rm -rf
  .next/static` lives inside `iam-console-ts:build`'s own `script:`, so it runs only when
  Moon actually EXECUTES that task. On a cache hit Moon hydrates `outputs: ['.next']` from its
  tarball instead, the `rm` never runs, and the guard's fallback walk then reads whatever CSS
  chunks that hydrated tree contains. A chunk from an earlier build can carry every sentinel
  and green the assertion on its own.

  Evidenced on this branch rather than reasoned about: Proof 3 in
  `docs/superpowers/specs/2026-09-08-sma-503-measurements.md` reports *"both sentinels present
  across 2 CSS file(s)"* on a cache-hit run, while M4b and M6 in that same file each state that
  a live `next build` writes exactly ONE CSS file. The second file in that run was a stale
  chunk.

  This is NOT fixed. Fixing it means moving the removal out of the cached task — a structural
  change to how the build task and the guard are ordered — and that was out of scope for the
  fix round that recorded this. Two things bound the exposure meanwhile: a change to
  `@paigasus/ui`'s sources re-keys `build`, so the run that MATTERS (the one the input in
  §11.3 exists for) is a cache miss and does run the `rm`; and the manifest resolver would take
  precedence over the walk if Turbopack ever started naming CSS in
  `app-build-manifest.json`, which M6 measured it does not.
