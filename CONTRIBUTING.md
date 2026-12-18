# Contributing to paigasus-core

Thanks for your interest in contributing. This document is the canonical guide
to how we work.

## Reporting issues

Open a [GitHub Issue](../../issues). The maintainer triages reports into an
internal Linear tracker, so you don't need Linear access to file one. Where you
can, include reproduction steps and name the affected workspace (`contracts`,
`rs`, `py`, or `ts`).

## Development workflow

1. Branch off `main` as `feature/sma-NNN-<slug>`, where `sma-NNN` is the Linear
   issue key and `<slug>` is a short kebab-case description — e.g.
   `feature/sma-357-bootstrap-rs-cargo-workspace`. External contributors without
   a Linear key may use `feature/<slug>`.
2. Make focused changes with conventional commits (see below).
3. Open a pull request against `main`. CI runs `moon ci` on every PR and must
   pass before merge.
4. Fill in the PR template's summary and acceptance-criteria checklist.

> **Branch-naming note:** this repo uses `feature/...`, a deliberate change from
> the `sven/...` form used in earlier Paigasus repos. Stick to `feature/...`.

## Local development

Tooling is orchestrated by [Moon](https://moonrepo.dev), and Moon itself is
version-pinned via [proto](https://moonrepo.dev/proto) in `.prototools`. One-time
setup:

```bash
# 1. Install proto (toolchain manager)
bash <(curl -fsSL https://moonrepo.dev/install/proto.sh) --yes
#    add proto to your shell PATH if the installer didn't (see its output)

# 2. Trust this repository's .prototools (proto 0.63 or newer, see the note below)
proto trust

# 3. Install the pinned Moon binary from .prototools
proto install

# 4. Verify
moon --version
```

Since proto 0.63, a local `.prototools` file must be trusted before proto applies its
`proto` pin, its `[plugins]` and its plugin-based tool pins. Without `proto trust`, a
plain `proto install` silently skips `buf`, `cargo-nextest`, `lefthook` and the other
vendored-plugin tools. CI is always trusted. A local shell can instead set
`PROTO_TRUSTED_PATHS` to the repository directory.

Moon downloads and pins the per-language toolchains (Rust, Node + pnpm, Python +
uv) from `.moon/toolchains.yml` on first use — no manual language installs needed.
`proto install` also provides the `buf` CLI, pinned in `.prototools` via a
vendored plugin at `.proto/plugins/buf.toml`.
Per-workspace specifics live in each workspace's `README.md`; the root
[README](./README.md#quickstart) summarizes the overall layout.

### Local development setup (git hooks)

Local git hooks enforce the commit-message and branch-name conventions before
CI sees them. They're managed by [lefthook](https://lefthook.dev) (pinned in
`.prototools`) and run [commitlint](https://commitlint.js.org) from `ts/`.

**Order matters:** run `proto install` *before* installing workspace
dependencies, so the lefthook binary is on `$PATH`:

```bash
proto install                 # installs moon, buf, lefthook
moon run repo:install-hooks   # one-time: writes .git/hooks/{commit-msg,pre-push}
```

`pnpm install` (in `ts/`) also installs the hooks via a `prepare` script, so
contributors who touch `ts/` get them automatically. Pure-Rust / pure-Python
contributors should run the `moon run repo:install-hooks` step above.

- **commit-msg** rejects non-Conventional-Commit messages.
- **pre-push** rejects branches not matching `^feature/[a-z0-9._-]+$`
  (`main` and `dependabot/*` are exempt).
- **Emergency bypass:** `git commit --no-verify` (CI still enforces the rule).
- **GUI git clients** (VS Code, IntelliJ, etc.) often launch with a stripped
  `$PATH`; if commits fail there with "command not found", add your proto shim
  directory (`~/.proto/shims`) to the client's environment.

> Output is buffered for passing tasks (`buffer-only-failure`, set as
> `taskOptions.outputStyle` in `.moon/tasks.yml`). Moon 2.2.5 has no CLI flag
> to override this per invocation; to stream a specific task locally, set
> `options.outputStyle: 'stream'` on the task definition.

### Running the full CI graph locally

Per-project Moon tasks (`<proj>:build`/`test`/`lint`/`fmt`) do not run the repo-level
gates. Before pushing a change that touches new crates, dependencies, or proto files, run
the full graph the same way CI does — the exact command is the marker-delimited block in
`CLAUDE.md`, under "Per-project Moon tasks ... do NOT run the repo-level gates".

That run already needs a reachable **Docker daemon**, because `paigasus-iam-rs:test`'s
suites are in the target list — this is an existing requirement, not a new one. As of
SMA-506 the full graph also runs `@paigasus/auth`'s `test-e2e` task, which additionally
needs a **locally installed Chromium**:

```bash
pnpm --dir ts exec playwright install --with-deps chromium
```

Run that once (and again after a Playwright version bump) before running the full-graph
command locally. CI installs Chromium itself on every run, so this step is a local-only
prerequisite.

## Commit messages

We follow [Conventional Commits](https://www.conventionalcommits.org). Use a
type plus a scope naming the workspace or area:

```
feat(rs): add PRN parser to paigasus-kernel
fix(contracts): correct pagination field number in common/v1
docs(py): document uv workspace setup
```

**Allowed types:** `feat`, `fix`, `docs`, `chore`, `refactor`, `test`, `ci`,
`build`, `perf`, `style`, `revert`.

**Allowed scopes:** `rs`, `py`, `ts`, `contracts`, `ci`, `docs`, `deps`,
`release`, `repo`, `claude`, `workspace`. A scope is **required** (use `repo`
or `workspace` for repo-wide changes). Note: a blank line is required before
any commit footer (e.g. `Closes #12`).

**Which commits release a crate (SMA-716).** release-plz opens a release for a
crate only when one of its commits is a releasing commit (`release_commits` in
`rs/release-plz.toml`):

- `feat`, `fix` or `perf` with the scope `rs`, `py`, `ts`, `contracts` or
  `deps`, or with no scope. A scope list such as `fix(rs,py)` releases only if
  every scope in it releases. One space after the comma is allowed:
  `fix(rs, py)` also releases.
- Any type with `!`, or a `BREAKING CHANGE:` footer.

The scopes `ci`, `docs`, `release`, `repo`, `claude` and `workspace` do not
release by type or scope alone. The PR title becomes the squash commit subject
on `main`, so the subject line decides the type and the scope.

A `BREAKING CHANGE:` or `BREAKING-CHANGE:` footer line changes this rule. This
footer can occur anywhere in the squash commit body, not only in the subject
line. It makes the commit release, even when the subject line uses a
non-releasing scope.

**Do not use `feat(ci)` or `fix(ci)` on a file inside a crate.** The filter
decides only whether a crate releases. The version level comes from all commits
since the last release. A `feat(ci)` commit on a crate path makes the next
release of that crate a minor bump. For a crate-file change that must not ship,
use `chore`, `ci`, `build`, `docs`, `refactor` or `test`.

**One exception (SMA-579):** the release commit that release-plz writes on its
own release PR — `chore: release`, `chore: release v<version>`, or
`chore(<package>): release v<version>` — is exempt, because release-plz builds
that message itself and none of the three shapes carries an allowed scope. The
exemption matches the whole message, so it applies only to a commit with an
empty body; write your own commits the normal way.

> **Maintenance rule (SMA-371):** these type and scope lists are enforced by
> `@paigasus/commitlint-config` (in `ts/packages/commitlint-config/index.cjs`),
> which is the source of truth. When you change either list — or the release-plz
> exemption above — update the config package **and** this section in the same
> PR. A new scope does not release until you also add it to `release_commits`
> in `rs/release-plz.toml`.

## Code conventions

- Every source file starts with an SPDX license header, using the language's
  comment syntax:
  - Rust / TypeScript / Protobuf: `// SPDX-License-Identifier: Apache-2.0`
  - Python: `# SPDX-License-Identifier: Apache-2.0`
- Hand-written config carries no SPDX header. Examples in this repo:
  `moon.yml`, `*.toml`, `*.yaml` / `*.yml`, `*.json`, `*.cjs` / `*.js` config
  (e.g. `commitlint.config.cjs`, ESLint/Prettier config), and dotfiles like
  `.gitignore` / `.editorconfig`. If you're unsure for a new file type, ask in
  the PR — it's almost always config.
- Generated files (lockfiles such as `Cargo.lock` / `uv.lock` /
  `pnpm-lock.yaml`, plus codegen output) carry whatever header the generator
  emits. Don't hand-edit a generated file's header.
- Markdown docs (`README.md`, `CONTRIBUTING.md`, ADRs, design specs) and the
  `LICENSE` file itself carry no SPDX header.
- Per-language formatting and linting are enforced by each workspace's Moon
  tasks; run the workspace's `lint`/`fmt` tasks before pushing once it's set up.

### Task routing by layer (SMA-401)

Per-language task files in `.moon/tasks/` route tasks by **project layer** (`inheritedBy.layers`,
combined with `languages`), so each task attaches only where it belongs:

- **Whole-tree checks** run **once** at the `configuration`-layer workspace roots
  (`py/moon.yml`, `ts/moon.yml`) — their tools read a central config, so one invocation covers
  the whole tree (including root-level files). These are py `lint`/`fmt`/`typecheck`/`test` and
  ts `lint`/`fmt`, defined in `.moon/tasks/python.yml` / `.moon/tasks/typescript.yml`.
- **Per-project tasks** attach to `library`/`application` projects only — they bind to each
  project's own config (`tsconfig.json`, `[project]`) or have no central config. These are py
  `build` and ts `build`/`typecheck`/`test`, defined in `.moon/tasks/python-project.yml` /
  `.moon/tasks/typescript-project.yml`.

The discriminator is *"does a central, cwd-independent config make one whole-tree run correct and
complete?"* — yes for the checks above (py reads `py/pyproject.toml`; ts `lint`/`fmt` read
`ts/eslint.config.js` / `.prettierrc.js`), no for ts `typecheck` (per-`tsconfig.json`) and ts
`test` (no central vitest config; per-package environments). So the workspace roots define no
`build`/`typecheck` (and the ts root no `test`), and those tasks fan out per project — Moon owns
each fan-out graph. A new `library`/`application` project is correct automatically; no per-project
opt-out is needed.

`fileGroups` live in each scoped task file next to the tasks that use them (Moon 2.2.5 does not
propagate global `.moon/tasks.yml` fileGroups to a project that inherits a task from a scoped
file), mirroring `.moon/tasks/rust.yml`.

### Moon project files

Hand-written `moon.yml` files use a fixed top-level field order so diffs
across workspaces stay readable and so generated/scaffolded files line up
with hand-written ones:

1. `$schema`
2. `id` (when present)
3. `layer`
4. `language`
5. `dependsOn`
6. `fileGroups`
7. `tasks`
8. `options`
9. Any remaining fields (alphabetical)

Use `layer:`, not the pre-2.x `type:` — Moon 2.2.5's parser rejects `type:`.
The values in active use are `library` (importable code, e.g. the rust
crates in `rs/crates/libs/` and the py packages in `py/packages/`),
`application` (runnable binary, e.g. `paigasus-gateway-rs`), and
`configuration` (workspace-root project that aggregates child projects,
e.g. `py/moon.yml`), and `tool` (non-language codegen/utility project,
e.g. `contracts`). Moon's full set of seven values is documented in its
[project config docs](https://moonrepo.dev/docs/config/project) — pick
`library` if unsure.

The three scaffold templates under `.moon/templates/{rust,python,typescript}/`
emit this same order, so `moon generate` output is consistent with
hand-written projects (SMA-381).

**App build artifacts (TypeScript):** every `ts/apps/*` that produces a build
artifact MUST define its own Moon `build` task with `outputs:` — as
`iam-console`, `gateway-console` and `agents-console` do (`next build` → `outputs: ['.next']`).
The `ts` root
excludes the inherited `build`/`typecheck` (SMA-394), so Moon's per-project
tasks own the build graph; a project that only inherits the default `build`
runs `tsc -p tsconfig.json --noEmit`, which type-checks but **emits nothing**.
An app without its own `build` task therefore passes a green build while
producing no artifact. The TypeScript app scaffold
(`.moon/templates/typescript/`, archetype `app`) emits this task for you.

**Config-only TS packages:** a TypeScript _package_ that is not a `tsc`
compilation unit (no `.ts` sources — a CommonJS/JSON config such as a shared
`eslint`/`prettier`/`commitlint` config; `commitlint-config` is the one today)
MUST exclude the inherited per-project `build`/`typecheck`:
`workspace.inheritedTasks.exclude: ['build', 'typecheck']`. Those tasks run
`tsc -p tsconfig.json --noEmit`, which fails `TS5058` with no `tsconfig.json`.
It stays `language: typescript` (so the workspace `lint`/`fmt` at the `ts` root cover its files
and the per-project `test` still attaches) and `layer: library` (importable/published code). The TypeScript scaffold
(`.moon/templates/typescript/`, archetype `config`) emits this block for you,
and the `ts:check-config-only` CI guard fails the build with an actionable
message if a config-only package is added without it.

## Contributor License Agreement

Before your first contribution can be merged you'll be asked to sign our
[Contributor License Agreement](./docs/CLA.md). One signature covers all of your
contributions while that version of the agreement is in force; you'll be asked again only when
its version changes. Once the CLA
service is linked to this repository, [cla-assistant](https://cla-assistant.io/) comments on
your first pull request with a link, and signing takes a click. The CLA preserves the project's
ability to relicense and dual-license contributed code. Signing is required: we don't merge
external contributions without it.

Once linked, the maintainer and bot accounts that open pull requests against this repository are
allowlisted and do not see the prompt.

### If the CLA check stays red after you sign

Two known causes, in the order you should check them.

**The check is stuck.** cla-assistant has a long-standing bug where the check does not
re-run after signing. Comment `/check-cla` on your pull request to ask cla-assistant to
re-check it. That runs a workflow which — being comment-triggered — reports only in this
repository's Actions tab, not on your pull request, so wait a few seconds and refresh the
checks list rather than looking for a new check to appear. A green run there only confirms
the request reached cla-assistant.io, not that the recheck actually cleared your PR — if the
check is still red after refreshing, open an issue.

**Your commits aren't attributed to your GitHub account.** cla-assistant matches the
*commit author* email, not the account that opened the pull request. If your commits
carry an email that isn't linked to your GitHub account, signing will never clear the
check. Fix it with (replace `<upstream>` with the remote you forked from, e.g. `upstream`
or `origin` depending on how you cloned):

```bash
git config user.email "YOUR_GITHUB_EMAIL"
git rebase --exec "git commit --amend --no-edit --reset-author" <upstream>/main
git push --force-with-lease
```

**Only run that if every commit on your branch is yours.** `--reset-author` rewrites the
author of *each* commit the rebase replays to whoever runs the command — it does not
re-attribute only the ones that were mis-addressed. If your branch carries a commit written
by someone else, that command silently reassigns their authorship to you, which is the
opposite of what a CLA needs: authorship is what determines who has to sign. On a mixed
branch, amend only your own commits instead — for a single one,
`git commit --amend --reset-author` while it is checked out, or an interactive
`git rebase -i <upstream>/main` where you `edit` just the commits that are yours.

This rewrites commit history, so your next push must be a force push — `--force-with-lease`
rejects it if someone else pushed to your branch in the meantime, which a bare `--force`
would silently overwrite.

### What we record

Signing records your GitHub username, your commit email address, the IP address of the
signing request, and a timestamp. Those records are held by cla-assistant.io, a service
operated by SAP SE. See the [CLA](./docs/CLA.md) for the retention position and what that
does and doesn't obligate the Project to — deletion or export of any given record is
subject to cla-assistant.io as the service operator, not to us.

## Internal references

For maintainers and contributors with workspace access:

- [Development Guidelines](https://www.notion.so/368830e8fbaa81d297a1f2dacf2f2ff5)
- [Polyglot Monorepo Scoping](https://www.notion.so/368830e8fbaa8101b0ffded7a3de3b53)
- [Architecture Decision Records](https://www.notion.so/368830e8fbaa816cb411c7ee1682c175)
