# SMA-1006: Centrally managed skills and plugins

- **Linear:** SMA-1006 (parent). Parts: see § 10.
- **Related:** SMA-756 (MCP gateway), SMA-917 (tool grants), SMA-918 and SMA-934 (MCP resources, MCP
  2026-07-28), SMA-852 (agent registry), SMA-925 (Bash sandbox), SMA-986 (BYOK, merged).
- **Status:** Draft, revision 6, waiting for Gate 1. Sven approved the outline and the answers to
  Q1-Q6 on 2026-12-22 and 2026-12-23 (§ 3). No adversarial challenge has been done.
- **Workspaces:** `contracts/`, `rs/` (IAM, gateway, agent host), `ts/` (consoles), and the
  `paigasus-helikon` repository.
- **ADR:** ADR-0032 (Notion), Proposed.

## 1. Intent

A team wants the same skills in every agent tool: Claude Code, Codex, Helikon agents and others.
Today each person copies them by hand, and copies get old.

This change adds one plugin registry for each organization. An admin publishes a plugin one time and
selects who gets it. The gateway serves it in the form that each client already understands. The
MCP servers of a plugin go through the MCP gateway, so the tool policy covers their calls.

**The registry controls distribution. It does not control execution.** A client keeps the files that
it has downloaded (§ 4, M5 and M6). Cedar tool decisions stay the only enforcement.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. IAM stores plugins and immutable versions for each organization.
- G2. A CI job can publish a version with an API key.
- G3. Plugin grants narrow the catalog from org to team to project to key. A lower level can only
  remove plugins.
- G4. Claude Code and Codex install from one gateway URL, with their own plugin commands. Each key
  sees only its own catalog.
- G5. A Helikon agent uses skills. An agent definition pins each plugin by version and digest.
- G6. The MCP servers of a plugin are servers of the org's MCP registry only.
- G7. The consoles show plugins, versions and grants.

### Non-goals

- Hooks, slash commands, subagents, LSP servers and stdio MCP servers in a plugin.
- Forcing a plugin onto a machine. That needs the managed settings of each client (§ 5.7).
- Removing files from a client after a revocation.
- Cursor, Gemini CLI and other clients as tested targets. They are not measured yet (§ 9).
- Skills over MCP in the first parts. It is the last part (§ 5.8).
- A public marketplace, plugin signing, and plugin dependencies.
- Scanning skill text for prompt injection.

### Anti-goals (a failure even if it works)

- A key gets the name, the text or the existence of a plugin that its grants do not allow. This
  includes Git objects that a client asks for by hash.
- A published version changes its content.
- A plugin brings an MCP server that does not go through the gateway.
- A plugin runs code on a client with no action of the model or the user.
- An API key appears in a served file, a log line, a metric or an error.
- An agent run uses a plugin version that its definition does not name.

## 3. Decisions

### 3.1 Approved on 2026-12-22

| Id | Decision |
|---|---|
| D1 | One registry. The records and the grants are in IAM, as the MCP server registry. |
| D2 | The gateway serves the catalog as a private, read-only Git marketplace. |
| D3 | The format is Agent Plugins 1.0: a root `plugin.json`, `skills/` and `mcp.json`. |
| D4 | A new role `plugin_user`. `gateway_user` does not get the right to pull plugins. |
| D5 | A plugin can name only MCP servers of the org's registry. No hooks and no stdio servers. |
| D6 | Replaced by Q1. The outline had S3-compatible object storage. |
| D7 | Order: registry, Git endpoint, Helikon, Skills over MCP. |

One point of the outline changed. The gateway does not need to generate a `.claude-plugin/plugin.json`
for each plugin, but it must write the version into each marketplace entry (§ 4, M3).

### 3.2 Questions

Q1, Q3, Q4 and Q5 were decided on 2026-12-22. Q2 and Q6 were decided on 2026-12-23.

| Id | Question | Answer |
|---|---|---|
| Q1 | Object storage or Postgres for the files | **Postgres first, behind a port.** IAM and the gateway do not use object storage today, so D6 adds a required service for each self-hosted install. With the caps of § 5.2 a version is at most 2 MiB. An S3 adapter can follow. |
| Q2 | How the gateway speaks Git | **gitoxide crates for the Git formats, and a small handler of our own for the two protocol commands** (§ 5.5.3). No complete server crate fits today (§ 5.5.4). A `git` binary is the fallback: the gateway image is `FROM scratch`, so it adds packages and a child process on the request path. |
| Q3 | Does a new version go live at once | **No.** Publish and promote are two steps. A CI key can publish, and an admin promotes. A flag on the plugin can turn on automatic promotion. |
| Q4 | How a person gets a credential for Git | **An API key in v1.** API keys belong to service accounts today, so a person needs a key from an admin. A Git credential helper with OIDC login is better, but it is its own project. |
| Q5 | Are script files in a skill allowed | **Yes, marked in the console.** Many skills need them. A script runs only when the model calls a shell tool, and the client's own permissions apply. |
| Q6 | Do plugin grants inherit, or are they opt-in | **They inherit, and a lower level can only remove**, as the tool grants (SMA-917) and as the approved outline. The model grants of SMA-986 are opt-in: a team gets nothing without a grant. There a grant spends money on another scope's key. A plugin costs nothing and holds no secret, and "everyone in the org gets it" is the usual wish. |

## 4. Measurements

Measured on 2026-12-21 and 2026-12-22 with Claude Code 2.1.354, codex-cli 0.179.0 and git 2.43.0 on
Linux. The server was `git http-backend` behind a small HTTP proxy with Basic auth, on plain
`http://127.0.0.1`. Each key got its own generated repository on the same URL. This is a mock, not
gateway code.

| Id | Question | Result |
|---|---|---|
| M1 | Does one URL serve both clients | Yes. Both added the marketplace from one `.claude-plugin/marketplace.json` and installed a plugin. |
| M2 | Can two keys see different catalogs | Yes. The second key got "not found" for the hidden plugin in both clients. |
| M3 | Is a root `plugin.json` enough | For Codex yes, but only with its `$schema` field. Claude Code finds the skills, but it does not read the version from this file. Without a version in the marketplace entry it uses the commit id, so a change to any plugin in the view looks like an update of every plugin. With the version in the entry, both clients show and update the right version. |
| M4 | Can each view be one commit with no parent | Yes. Both clients updated 1.0.0 → 1.1.0 across unrelated histories. |
| M5 | A plugin leaves the catalog | After a refresh, Claude Code reports "failed to load" and Codex does not list it. The cached files stay on disk in both. |
| M6 | The key is revoked | The refresh fails with an authentication error. The installed plugin stays enabled in both. |
| M7 | Which Git protocol | Every request had `Git-Protocol: version=2`. Claude Code sent a shallow fetch. Codex did not. |
| M8 | Is static ("dumb") HTTP enough | No. `git clone --depth 1` fails: "dumb http transport does not support shallow capabilities". |
| M9 | How the credential travels | From a Git credential helper. The clients turn off prompts. Git sends the first request with no credential, so the server must answer 401 with `WWW-Authenticate: Basic`. |
| M10 | Can a plugin's MCP server use the key | Claude Code: yes. `"Authorization": "Bearer ${PAIGASUS_API_KEY}"` in `.mcp.json` arrived with the value. Codex: **not proven**. `codex mcp list` did not show the server, and a short `codex exec` sent no request to it. |
| M11 | Does the client refresh by itself | Codex: yes, `codex exec` fetched the marketplace at start. Claude Code: not measured. Its documentation has an `autoUpdate` setting for a marketplace. |
| M12 | First MCP request of Claude Code | It sends a `server/discover` probe and then `initialize` with a `2025-11-…` version. This agrees with SMA-934. |
| M13 | Can gitoxide crates replace the `git` binary | Yes, in a spike (`gix-pack` 0.78, `gix-object` 0.67, `gix-packetline` 0.24, axum). A full clone, a shallow clone, an update and a no-op fetch worked. The files were identical, `git fsck --strict` passed, and the tree id was the one that `git` computes. A commit of another view was refused. Both CLIs added, installed and updated a plugin, and the isolation of M2 held. The Git module has about 110 lines. |

## 5. Design

### 5.1 Model

- A **plugin** has a name that is unique in the org, case ignored. Grammar:
  `^[a-z0-9][a-z0-9-]{0,63}$`.
- A **version** is immutable. It has a semantic version, a digest (`sha256` over a canonical list of
  path, size and file hash), and a status: `published` or `yanked`.
- The **current version** is the one that marketplaces serve. Promote sets it. Rollback is a promote
  of an older version.
- A yanked version cannot be promoted, and new agent definitions cannot pin it. A plugin whose
  current version is yanked leaves the catalog.
- The same version with the same digest is an idempotent publish. The same version with a different
  digest is refused.

### 5.2 Publish checks

The input is one zip file. IAM reads it with streaming limits and refuses the whole file on an error.
All limits are settings. The defaults are:

- 512 files, 512 KiB for each file, 2 MiB in total after decompression.
- Relative paths only. No `..`, no symlink, no `.git`, no two paths that differ only in case.
- Allowed at the root: `plugin.json`, `mcp.json`, `skills/`, `README.md`, `LICENSE*`, `assets/`.
  Everything else is refused. This covers hooks, commands, agents and the manifests of one client.
- `plugin.json` must agree with the Agent Plugins 1.0.0 schema. The schema is stored in the
  repository, not fetched.
- The `extensions` object of `plugin.json` is refused if it is not empty. A client can read more
  settings from it. For example, Codex can read hooks from its own namespace. An allow-list can
  follow when there is a need.
- Each `skills/<name>/SKILL.md` has a front matter with `name` and `description`. The keys `hooks`
  and `allowed-tools` are refused, because they give rights on the client.
- The form ``!`command` `` in a `SKILL.md` is refused. Claude Code can run it when the skill loads,
  before the model decides anything. The builder checks the exact syntax in the current
  documentation.
- A file under `scripts/`, or with an executable file type, sets `has_scripts` on the version (Q5).

### 5.3 MCP servers in a plugin

- In the source, an entry of `mcp.json` names a label: `{"type": "http", "url": "paigasus-mcp:github"}`.
  Any other URL, any header and any `command` is refused.
- The label must exist in the org's MCP registry at publish. A label that is removed later stays in
  the plugin, and its calls get the 404 of SMA-756.
- The gateway writes the real URL, `<public_base_url>/mcp/github`, when it renders the catalog. For
  Claude Code it adds the header `Authorization: Bearer ${PAIGASUS_API_KEY}`. The file holds the name
  of the variable, never a value.
- `/mcp/{label}` can need an upstream credential in `paigasus-upstream-authorization`. The name of
  its environment variable is a new optional field of the server's entry in the MCP registry. Only a
  principal that manages the registry can set it. A plugin cannot name a variable. Otherwise a
  publisher could name any secret of the user, and the client would send it to that server. The
  registry accepts only `^PAIGASUS_UPSTREAM_[A-Z0-9_]{1,64}$`. The gateway checks the name again
  before it renders, because a name with `}` could add a second variable to the header. When the
  field is set, the gateway renders the header `paigasus-upstream-authorization: ${<name>}` for Claude Code. The value
  of the variable is the whole header value, with its scheme. The builder tests what each
  client does when the variable is not set.
- The Codex form is open until M10 is settled. If Codex cannot send the key, the plugin's skills
  still work there, and the user adds the MCP server by hand.
- A plugin does not grant tool access. The key still needs `mcp_user`, and Cedar still decides.

### 5.4 IAM

**Tables** (one new migration, `m0027` if no other migration lands first):

- `plugin`: PK (`org_id`, `name_key`), `description`, `current_version`, `auto_promote`, timestamps.
- `plugin_version`: PK (`org_id`, `name_key`, `version`), `digest`, `total_bytes`, `file_count`,
  `has_scripts`, `mcp_labels`, `status`, `published_by`, `published_at`.
- `plugin_blob`: PK (`org_id`, `digest`), `content` (only with Q1 = Postgres).
- `plugin_grant` and `plugin_grant_entry`: the same shape and revision rule as `tool_grant` and
  `tool_grant_entry` (SMA-917 § 5.2).

**Service.** A new `PluginService` in `iam/v1`: `PublishPluginVersion`, `PromotePluginVersion`,
`YankPluginVersion`, `SetPluginAutoPromote`, `ListPlugins`, `ListPluginVersions`, `GetPluginGrant`, `PutPluginGrant`,
`DeletePluginGrant`, `GetEffectivePlugins`, `GetPluginBundle`. Publish is also a REST route, so a CI
job needs only `curl`.

**Actions and roles:**

| Action | Kind | Held by |
|---|---|---|
| `PullPlugins` | write, as `InvokeMcpTool`, so an archived org is refused | `plugin_user`, `platform_admin` |
| `PublishPlugins` | write | `plugin_publisher`, `org_admin` |
| `ManagePlugins` (promote, yank, set `auto_promote`) | write | `org_admin` |
| `ReadPlugins` | read | `org_admin`, `team_admin`, `project_admin` |
| `ManagePluginGrants`, `ReadPluginGrants` | write, read | `org_admin`, `team_admin`, `project_admin` |

`auto_promote` is `false` by default. Only `SetPluginAutoPromote` changes it, with `ManagePlugins`. A
publish request has no such field.

`plugin_publisher` is a new role for CI. The actions are in the IAM namespace, not in `Pgs::Gateway`,
so a tenant `permit` for tools does not become wider. `STARTER_POLICY_REVISION` (16 on 2026-12-25) and its hash change.

`ListPlugins` and `ListPluginVersions` need `ReadPlugins`. An `org_admin` sees the whole registry. A
`team_admin` or a `project_admin` sees the effective set of that team or project. This is enough to
grant plugins to the level below, and it does not show a plugin that a level above removed. `org_member` does not get `ReadPlugins`. Every other caller uses
`GetEffectivePlugins` or `GetPluginBundle`. Both need `PullPlugins` and see only the effective set. A
plugin outside that set gets the same answer as a plugin that does not exist.

`GetPluginGrant` returns every stored entry of the subject with a state, as the tool grants do: active,
blocked by a level above, or deleted. A blocked name is visible here on purpose. An admin of this
subject selected it, and the screen must explain why it has no effect. The entry holds only the name.
The anti-goal of § 2 is about keys, and a key cannot call this method.

**Grants** follow SMA-917: no row means inherit, the effective set is the intersection of the chain,
the action is checked at the parent of the subject, and a grant blocks a new plugin until an admin
selects it. One domain function in `paigasus-iam-core` computes the set. Unlike tool grants, no Cedar
is generated: IAM returns the set directly in `GetEffectivePlugins`.

**Events.** Each change writes an audit event and publishes `iam.policy.plugins.changed`. The gateway
already flushes its cache on `iam.policy.>`.

### 5.5 Gateway: the Git marketplace

#### 5.5.1 Routes and auth

- `GET /git/plugins.git/info/refs?service=git-upload-pack` and
  `POST /git/plugins.git/git-upload-pack`. Every other Git service gives 403.
- The routes exist only with `[plugins] enabled = true` (default `false`).
- Auth is HTTP Basic. The password is a Paigasus API key and the user name is ignored. This is a new
  credential source for this route group only. The key then goes through the usual IAM check with
  `PullPlugins`.
- A missing or bad credential gives 401 with `WWW-Authenticate: Basic realm="paigasus"`. A key
  without the right gives 403. A root-scope key has no org and gives 403.
- A DPoP-bound key is refused, because Git cannot send a proof.

#### 5.5.2 The view

A **view** is the set of (name, version, digest) that a key can see. The gateway renders it into one
tree:

```
.claude-plugin/marketplace.json          # each entry has the version, M3
plugins/<name>/plugin.json               # with $schema, M3
plugins/<name>/skills/…
plugins/<name>/mcp.json and .mcp.json    # rendered, § 5.3
```

- The view becomes one commit with no parent on `refs/heads/main` (M4). The author, the dates and the
  order are fixed, so the same render input always gives the same commit id.
- The **render input** is everything that can change the tree: the view, the MCP label and the
  upstream variable name of each MCP entry, `public_base_url`, and a renderer revision. The cache key
  is a hash over the whole render input. Two keys share a cached pack only when it is equal. The
  renderer is a pure function of this one value, so a new input cannot be left out of the key. The
  cache has a byte limit.
- When IAM is not available, the gateway serves a view only while its cached grants are fresh. After
  that it gives 503. It never serves an old view past that time.

#### 5.5.3 The Git server

Protocol version 2 only. A client that does not ask for version 2 gets a clear error. The server
supports `ls-refs` and `fetch`, one ref, and shallow fetches. It does not support `filter`.

One commit with no parent makes this small: every fetch gets the whole pack, and a shallow fetch has
the same content. A `want` that is not the commit of the caller's own view is refused. This is the
control against reading another view by hash.

**We do not write Git formats ourselves.** `gix-object` gives the objects and their ids, `gix-pack`
writes the pack, and `gix-packetline` reads and writes the frames. Our code is the renderer and the
handler for `ls-refs` and `fetch`. It is pure code in `paigasus-gateway-core`. The parser has a byte
limit and a fuzz target.

The gitoxide crates are `0.x` and often have breaking releases. Pin them as one group, behind one
module with a small interface (`render`, `advertise`, `command`).

#### 5.5.4 Crates that were checked (2026-12-22)

| Crate | Result |
|---|---|
| gitoxide (`gix-*`) | **Chosen for the formats.** It is the established Rust Git library. It has no server side yet: its status page lists the upload-pack plumbing as open work. |
| `rust-git` 0.4.0 | Good fit on paper: server side, in-memory store, no file system, 0BSD or Apache-2.0. But the first release was on 2026-11-28, and it uses hash and compression crates that are not widely used. Check it again later. Not tested. |
| `gunnar-wire` 2.0.0 | A complete upload-pack state machine on top of gitoxide. AGPL-3.0-only, so `deny.toml` refuses it. |
| `gitserver-core` 0.0.3 | MPL-2.0. Its documentation describes repositories on disk. The last release was in April 2026. |
| `git-zero-server` 0.2.0 | Two releases on two days in October 2026. Too young. |
| `git2` (libgit2) | C code. It has no server side for smart HTTP. It could only write the pack. |

When gitoxide gets a server side, our handler can be replaced by it.

### 5.6 Helikon and the agent host

Helikon has no skill support today.

**Helikon:** a new crate, `paigasus-helikon-skills`:

- A trait `SkillSource` with a directory source and an in-memory source. The crate knows nothing
  about Paigasus.
- The agent instructions get a short list of skill names and descriptions. The text is stable for a
  run, so prompt caching keeps working.
- Two tools: `load_skill(name)` returns the `SKILL.md` body, and `read_skill_file(name, path)`
  returns one file. A path outside the skill is refused.
- Skill text arrives as a tool result, not as system text. So hooks and result screening see it.

**Agent host:**

- `Agent` in `agents/v1` gets `repeated PluginRef plugins` with name, version and digest. The host
  checks each one against the registry on write.
- A run loads the pinned version. A promote does not change an agent. The console shows that a newer
  version exists.
- The host gets a bundle from the gateway with its own key: `GET /v1/plugins/{name}/versions/{version}`.
  The route needs `PullPlugins`, and the plugin must be in the effective set of the key. A pinned
  version does not have to be the current one. A plugin outside the set gives the same 404 as an
  unknown one.
- The host checks the digest and caches the bytes by digest. Before each new run it asks for the
  status of each pinned version, also when the bytes are in the cache. If it cannot get the status,
  the run does not start.
- An agent belongs to an org and has no team or project. The scope of a run comes from the principal
  of its inbox. So the status request names that principal. IAM finds the scope that owns it: the
  team or project of a service account, or the org for all other principals. Each pinned plugin must
  be in the effective set of that scope **and** in the set of the host's key. The principal can only
  make the set smaller, so the request needs no extra right. A principal of another org is refused.
- A pinned plugin that is outside this set stops the run with a clear error. The host does not start
  the run without the plugin, because the agent would then behave in a different way with no notice.
- A yanked version stops new runs of the agent with a clear error. The operator must pin another one.
- Scripts run only in the Bash sandbox of SMA-925, and only when the agent has that tool.
- The MCP servers of a plugin are not started in this part. The agent host does not use the MCP
  gateway today. A follow-up covers it.

### 5.7 Client setup

The tenant guide gives these steps. A `just` recipe or an MDM profile can apply them.

- **Git credential:** a credential helper for the gateway host that reads the key.
- **Key for MCP calls:** the client process needs `PAIGASUS_API_KEY` in its environment. The Git
  credential helper does not set it. Without it, the skills work and the MCP servers of a plugin
  answer 401. A server with an upstream credential also needs its `PAIGASUS_UPSTREAM_…` variable
  (§ 5.3). The guide shows how to load both from the same secret store as the helper.
- **Claude Code:** `claude plugin marketplace add https://<gateway>/git/plugins.git`. For a fleet, the
  managed settings `extraKnownMarketplaces` (with `autoUpdate`) and `enabledPlugins`.
  `strictKnownMarketplaces` limits the sources.
- **Codex:** `codex plugin marketplace add https://<gateway>/git/plugins.git`. For a fleet, the system
  `config.toml` and `[marketplaces] restrict_to_allowed_sources` in `requirements.toml`.

### 5.8 Skills over MCP (last part)

The MCP extension `io.modelcontextprotocol/skills` serves skills with no install. Claude Code has it
in beta from 2.1.331. We found no evidence of Codex support. It needs MCP `2026-07-28` (SMA-934) and
resources through the gateway (SMA-918). It uses the same registry and grants, so nothing in the
first parts is lost.

## 6. Errors, limits and records

- New `ErrorReason` values: invalid bundle, duplicate version, unknown plugin, yanked version, limit
  exceeded, grant exceeds parent. The error-code gates apply.
- Limits for each org (settings): 200 plugins, 100 versions for each plugin.
- Metrics: pulls by client and outcome, view renders, cache hits, pack bytes. The client comes from a
  fixed list, never from the raw user agent.
- One log line for each pull: org, key id, view digest, outcome.

## 7. Security

| Threat | Control |
|---|---|
| A CI key publishes a bad skill to everyone | Publish and promote are separate (Q3). This does not help a plugin with `auto_promote`: there a CI key can reach every client. The console shows a warning when an admin turns it on. |
| A plugin makes a client send another secret to an MCP server | The registry names the variable, not the plugin (§ 5.3). |
| A client asks for the objects of another view | Only the caller's own commit is a valid `want` (§ 5.5.3). |
| A skill tells the model to do harm | Not prevented here. The publish review, the client's permissions and Cedar apply. |
| A removed plugin stays on a laptop | Accepted (M5, M6). Revoke the tools or the key. |
| A zip bomb or a path escape | Streaming limits and the path rules (§ 5.2). |
| A plugin adds an MCP server outside the policy | Labels only (§ 5.3). |
| A leaked key in a Git URL | Basic auth from a helper. The guide says never to put the key in the URL. |

## 8. Tests

- **Interop, in CI:** the real `claude` and `codex` binaries, with pinned versions, against the real
  gateway. The cases are M1 to M6, plus a yank and a rollback.
- **Git protocol:** clone, shallow clone and fetch with the oldest and newest supported git. Compare
  the tree with the one that `git` itself writes. `git fsck` must pass.
- **Isolation:** a property test over random grants. No view has a plugin outside the effective set,
  and a foreign commit id is refused.
- **Determinism:** the same render input gives the same commit id on two replicas. A change to each
  single part of the input changes the cache key.
- **Agent scope:** a project grant that removes a plugin stops a run for a service account of that
  project, also when the bytes are in the cache. The same agent still runs for the org.
- **Publish:** a table of bad bundles, one for each rule of § 5.2.
- **Helikon:** `load_skill` with a scripted model, and a path escape.

## 9. Risks and unknowns

- **Git versions.** The spike used git 2.43.0 only. The tests of § 8 must cover the oldest and the
  newest supported version.
- **M10.** Codex and the MCP key. Settle this first in the Git part, because it changes the renderer.
- **TLS.** The measurements used plain HTTP on loopback. The interop tests must use TLS.
- **Other clients.** Cursor, VS Code and others say that they support Agent Plugins, but we have not
  tested if they accept a private Git marketplace.
- **Client changes.** Both plugin systems move fast. The pinned interop test finds a break, and a
  scheduled run with the newest versions gives an early warning.
- **People and keys (Q4).** One key for many people makes the pull log less useful.

## 10. Parts

| Part | Issue | Needs |
|---|---|---|
| A. IAM and contracts: registry, publish, promote, yank | SMA-1007 | Gate 1 |
| B. IAM: plugin grants for team, project and key | SMA-1009 | A |
| C. Gateway: read-only Git marketplace | SMA-1011 | A, B |
| D. Consoles: plugins, versions and grants | SMA-1012 | A, B |
| E. Helikon: `paigasus-helikon-skills` | SMA-1008 | Gate 1 |
| F. Agent host: pinned plugins, and the gateway bundle route | SMA-1010 | A, B, E |
| G. Gateway: Skills over MCP | SMA-1013 | C, SMA-918, SMA-934 |

A, B and C together are the first useful release: Claude Code and Codex get managed plugins.
E can go in parallel with A.

## 11. Sources

- Measurements: § 4.
- Claude Code: <https://code.claude.com/docs/en/plugins/org> and
  <https://code.claude.com/docs/en/plugins/marketplace-reference>
- Codex: <https://developers.openai.com/plugins/build/plugins> and
  <https://learn.chatgpt.com/docs/enterprise/managed-configuration>
- Agent Plugins 1.0.0: <https://agent-plugins.org/specification>
- Skills over MCP: <https://skills.extensions.modelcontextprotocol.io/specification/beta/skills>
