# SMA-1006: Centrally managed skills and plugins

- **Linear:** SMA-1006 (parent). Parts: see § 10.
- **Related:** SMA-756 (MCP gateway), SMA-917 (tool grants), SMA-918 and SMA-934 (MCP resources, MCP
  2026-07-28), SMA-852 (agent registry), SMA-925 (Bash sandbox), SMA-986 (BYOK, merged).
- **Status:** Draft, revision 7, waiting for Gate 1. Sven approved the outline and the answers to
  Q1-Q6 on 2026-12-22 and 2026-12-23 (§ 3). An adversarial challenge was done on 2026-12-25. § 12
  lists its result and the choices R1-R8, which Sven approved on the same day.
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
  includes Git objects that a client asks for by hash. The one exception is a key whose service
  account holds an admin role: it reads what that role can read (§ 5.4).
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
  path, size and file hash), and a status: `published`, `yanked` or `purged`. The digest covers the
  source bundle, not the rendered files. The file mode is not stored: each rendered file has the mode
  `100644`.
- The **current version** is the one that marketplaces serve. Promote sets it. Rollback is a promote
  of an older version.
- A version is **released** when it was promoted at least one time (`first_promoted_at`). Only an
  admin read (§ 5.4) returns a version that is not released.
- Two sets are different, and each rule names the one that it uses:
  - The **allowed set** of a scope is the result of the grant chain over the plugins of the org.
  - The **catalog** of a scope is the part of the allowed set that has a current version which is not
    yanked. The Git marketplace serves the catalog.
- A yanked version cannot be promoted, and new agent definitions cannot pin it. A plugin whose
  current version is yanked leaves the catalog, but it stays in the allowed set. So an agent that
  pins another version of it still runs. The bundle route does not serve a yanked version.
- **Automatic promotion** (`auto_promote`) promotes a new version only if it is higher than every
  version that was ever current, and it is not a pre-release. A promote of an older version by hand
  sets `auto_promote` to `false`, so the next CI publish does not undo a rollback. A version with
  build metadata (`+…`) is refused, because semantic versioning gives it no order.
- **Purge** removes the bytes of a yanked version. The row, the version and the digest stay, so the
  version cannot be published again. This is the way to remove a secret that was published by mistake.
  The bytes also leave the server caches: the pack cache of the gateway (§ 5.5.2) and the bundle cache
  of the agent host (§ 5.6). Copies on clients (M5, M6) and in database backups stay. So the owner must
  also replace the secret, and the console says this at a purge.
  A purge removes one version. Another version can contain the same file. So the console lists the
  other versions that have a file with the same hash, and the admin selects which of them to purge too.
  IAM never purges a version that the admin did not select.
  **Delete** is possible only when each version of the plugin is purged. The plugin then leaves the
  allowed set of every scope, and its name stays reserved.
- The same version with the same digest is an idempotent publish. It returns the stored version with
  its status, and it does not undo a yank or a purge. The same version with a different digest is
  refused.

### 5.2 Publish checks

The input is one zip file. IAM reads it with streaming limits and refuses the whole file on an error.
All limits are settings. The defaults are:

- 512 files, 512 KiB for each file, 2 MiB in total after decompression.
- A path has only the characters `[A-Za-z0-9._-]` and `/`. No part of a path starts with a dot, is
  empty or ends with a dot. This refuses `..`, `.git`, backslashes, control characters, `git~1` and
  other Unicode forms. No symlink, no duplicate entry, and no two paths that differ only in case.
- Allowed at the root: `plugin.json`, `mcp.json`, `skills/`, `README.md`, `LICENSE*`, `assets/`.
  Everything else is refused. This covers hooks, commands, agents and the manifests of one client.
- `plugin.json` must agree with the Agent Plugins 1.0.0 schema. The schema is stored in the
  repository, not fetched.
- `plugin.json` must have a `name` and a `version`, and they must be the same as in the publish request.
  The digest covers this file, so two versions of an org never have the same digest or share a blob.
- The `extensions` object of `plugin.json` is refused if it is not empty. A client can read more
  settings from it. For example, Codex can read hooks from its own namespace. An allow-list can
  follow when there is a need.
- Each directory `skills/<name>/` has a file `SKILL.md`. That name in any other spelling or at any
  other place is refused.
- The front matter of a `SKILL.md` can have only the keys `name`, `description`, `license` and
  `metadata`. The first two are required. Every other key is refused, because a client can give rights
  for it (for example `hooks` and `allowed-tools`). A duplicate YAML key is refused. The description
  has at most 1024 characters and no control characters. A plugin has at most 50 skills.
- The form ``!`command` `` in a `SKILL.md` is refused. Claude Code can run it when the skill loads,
  before the model decides anything. The builder checks the exact syntax in the current
  documentation.
- A file under `scripts/`, or with an executable file type, sets `has_scripts` on the version (Q5).
- IAM checks its limits at start-up. A bundle must fit in the 4 MiB decode limit of tonic, as the tool
  policy limits do today. The REST route has its own body limit that agrees with the bundle limit.

The parser needs a zip crate and a JSON Schema crate. `rs/Cargo.lock` has neither today. The YAML
crate `serde_norway` is already there. Part A names the crates, checks them against `deny.toml`, and
adds fuzz targets for the zip reader and the front matter reader.

### 5.3 MCP servers in a plugin

- In the source, an entry of `mcp.json` names a label: `{"type": "http", "url": "paigasus-mcp:github"}`.
  Any other URL, any header and any `command` is refused.
- The label must exist in the org's MCP registry at publish. The error tells a publisher if a label
  exists. This is accepted.
- What the renderer does with an entry:
  - `[mcp]` is off in the gateway, or the label is disabled or deleted: the entry is left out. The
    skills of the plugin stay.
  - The registry cannot be read: the answer is 503. The gateway does not serve a view without the
    entries, because a client would remove the servers.
- `plugins.public_base_url` is a new setting of the gateway. It is required when `[plugins]` is on. It
  must be `https` with no path, query or user info. Plain `http` is allowed for loopback only.
- The gateway gets the registry with the compiled tool policies (`GetCompiledToolPolicies`), and only
  the enabled servers. So `[plugins]` has the same requirement as `[mcp]`: `[tool_policy]` with the
  IAM source. The new variable field also increases `MAX_MCP_SERVER_RECORD_BYTES`.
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

- `plugin`: PK (`org_id`, `name_key`), `current_version`, `auto_promote`, `deleted_at`, timestamps.
- `plugin_version`: PK (`org_id`, `name_key`, `version`), `digest`, `total_bytes`, `file_count`,
  `has_scripts`, `mcp_labels`, `description`, `status`, `published_by`, `published_at`,
  `first_promoted_at`. The description comes from the `plugin.json` of this version, so the digest
  covers it and it goes live only with a promote.
- `plugin_blob`: PK (`org_id`, `digest`), `content` (only with Q1 = Postgres), and the path and hash of
  each file, for the purge list.
- `plugin_grant_state`: PK `org_id`, `next_revision`. It gives the revision numbers and it is the lock
  for a grant write, as `tool_grant_state`.
- `plugin_grant` and `plugin_grant_entry`: the same shape and revision rule as `tool_grant` and
  `tool_grant_entry` (SMA-917 § 5.2).

**Service.** A new `PluginService` in `iam/v1`: `PublishPluginVersion`, `PromotePluginVersion`,
`YankPluginVersion`, `PurgePluginVersion`, `DeletePlugin`, `SetPluginAutoPromote`, `ListPlugins`,
`ListPluginVersions`, `GetPluginVersionContent`, `GetPluginGrant`, `PutPluginGrant`,
`DeletePluginGrant`, `GetEffectivePlugins`, `GetPluginBundle`, `CheckAgentPlugins` (§ 5.6). Publish is
also a REST route, so a CI job needs only `curl`. The first publish of a name creates the plugin, with
`auto_promote` = `false` and no current version.

**Actions and roles:**

| Action | Kind | Held by |
|---|---|---|
| `PullPlugins` | write, as `InvokeMcpTool`, so an archived org is refused | `plugin_user`, `platform_admin` |
| `PublishPlugins` | write | `plugin_publisher`, `org_admin` |
| `ManagePlugins` (promote, yank, purge, delete, set `auto_promote`, read the content of each version) | write | `org_admin` |
| `ReadPlugins` | read | `org_admin`, `team_admin`, `project_admin`, `agent_admin` |
| `ManagePluginGrants`, `ReadPluginGrants` | write, read | `org_admin`, `team_admin`, `project_admin` |

`plugin_user` can be granted at an org, a team or a project, as `mcp_user`. `plugin_publisher` can be
granted at an org only.

`PublishPlugins`, `ManagePlugins` and `ManagePluginGrants` go into `REFUSED_FOR_AGENT_EGRESS`.
Otherwise an agent could publish or promote the skill that changes its own next instructions.

**Whose set a pull uses.** `GetEffectivePlugins` and `GetPluginBundle` follow `ListAvailableModels`.
For an API key, IAM takes the key id and the scope from the authenticated credential only. A request
for another scope is `Forbidden`. An OIDC caller must name a scope. The gateway sends the caller's own
key to these methods, not its service credential. So a direct call to IAM cannot go around a grant on
the key.

**Review before a promote.** `GetPluginVersionContent` returns the files of each version that is not
purged, also when it is not released or is yanked. It needs `ManagePlugins` at the org. The console
shows the files and the difference from the current version on the promote screen. Without this read,
an admin would promote a skill without seeing it.

`auto_promote` is `false` by default. Only `SetPluginAutoPromote` changes it, with `ManagePlugins`. A
publish request has no such field.

`plugin_publisher` is a new role for CI. The actions are in the IAM namespace, not in `Pgs::Gateway`,
so a tenant `permit` for tools does not become wider. `STARTER_POLICY_REVISION` (16 on 2026-12-25) and its hash change.

`ListPlugins` and `ListPluginVersions` need `ReadPlugins`. An `org_admin` sees the whole registry. An
`agent_admin` sees the allowed set of the org and its released versions, to pin them. A
`team_admin` or a `project_admin` sees the allowed set of that team or project. This is enough to
grant plugins to the level below, and it does not show a plugin that a level above removed. `org_member` does not get `ReadPlugins`. Every other caller uses
`GetEffectivePlugins` or `GetPluginBundle`. Both need `PullPlugins` and see only the allowed set. A
plugin outside that set gets the same answer as a plugin that does not exist.

`GetPluginGrant` returns every stored entry of the subject with a state, as the tool grants do: active,
blocked by a level above, or deleted. A blocked name is visible here on purpose. An admin of this
subject selected it, and the screen must explain why it has no effect. The entry holds only the name.
A key of a service account with an admin role can call this method too, as `GetToolGrant` permits today.
The anti-goal of § 2 has this exception.

**Grants** follow SMA-917: no row means inherit, the allowed set (§ 5.1) is the intersection of the chain,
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
- Only the API-key leg runs. The usual Bearer path tries an OIDC token after the key, and this route
  must not do that. An OIDC token as the password gives 401.
- The request rate limit comes before the view, as on `/mcp/{label}`. It also applies to the bundle
  route of § 5.6.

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
  cache has a byte limit. An `iam.policy.plugins.changed` event empties the pack cache. Each pack also
  has a maximum age of 1 hour, counted from its render, so a purged file leaves the cache without NATS
  too.
- When IAM is not available, the answer is 503. The key check has no cache, so no request can reach a
  cached view without IAM. The cache of grants only decreases the load. Its lifetime is 30 seconds, and
  an `iam.policy.>` event flushes it. So a grant change has an effect after 30 seconds at most, also
  without NATS.
- **View size.** The current versions of one org have at most 64 MiB and 10,000 files together (a
  setting). IAM checks this at each promote and refuses the promote over the limit. A grant can only
  remove plugins, so no view of a lower scope can be larger.
- **Render load.** One render runs at a time for each render input, and other requests wait for it. A
  setting limits the parallel renders (default 2). A render runs off the async runtime, and the pack is
  sent as a stream. A request that waits too long gets 503 with `Retry-After`.

#### 5.5.3 The Git server

Protocol version 2 only. A client that does not ask for version 2 gets a clear error. The server
supports `ls-refs` and `fetch`, one ref, and shallow fetches. It does not support `filter`.

One commit with no parent makes this small: every fetch gets the whole pack, and a shallow fetch has
the same content. A `want` that is not a commit of the caller's own view is refused. This is the
control against reading another view by hash.

`ls-refs` and `fetch` are two requests, and a promote can come between them. So a replica keeps, for
5 minutes, the last commits that it advertised to each key. It accepts such a commit only if all of these
are true now:

- Every plugin in it is still in the allowed set of the key.
- Every version in it has the status `published`. This refuses yanked and purged versions.
- Every MCP entry in it would be rendered in the same way: the label is enabled, and the variable name
  and `public_base_url` are the same.

The older versions are not in the catalog, so the gateway sends their names and versions with
`GetEffectivePlugins`, and IAM returns the status of each one. The replica asks IAM for this at each
fetch of an older commit and does not use the grant cache. The list of commits has a size limit. Another replica does not know the commit and refuses it. The client must then start again.
Git can compress a `fetch` body, so the byte limit applies after decompression.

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
- The body of a skill arrives as a tool result, so tool hooks see it. The names and the descriptions are
  system text that a publisher controls. The limits of § 5.2 apply to them. Nothing screens tool
  results in the agent host today: it screens inbox events and tool calls. So skill text is not
  screened, and the review before a promote is the control.

**Agent host:**

- `Agent` in `agents/v1` gets `repeated PluginRef plugins` with name, version and digest. The host
  checks each one against the registry on write. Only a released version that is not yanked can be
  pinned.
- A run loads the pinned version. A promote does not change an agent. The console shows that a newer
  version exists.
- The host gets a bundle from the gateway with its own key: `GET /v1/plugins/{name}/versions/{version}`.
  The route needs `PullPlugins`, and the plugin must be in the allowed set of the key. The version must
  be released, but it does not have to be the current one. It returns the source bundle, so the host can
  check the digest. A plugin outside the set, or a version that is not released, gives the same 404 as
  an unknown one.
- The host checks the digest and caches the bytes by digest. At the start of each run it asks IAM for
  the status of each pinned version, also when the bytes are in the cache. This is one call,
  `CheckAgentPlugins` (org, principal, list of name, version and digest).
- When the answer is `purged`, the host deletes the cached bytes of that digest. A cached bundle also has
  a maximum age of 24 hours, counted from its download. This covers a version that no agent pins now.
- The check and the bundle read run next to the principal check, before the resolution step can write
  the `executing` marker. After the marker, a failed read would lose an approved tool call. IAM not
  available is a transient end. A yanked, purged or refused plugin is a deterministic end. A run that
  resumes after an approval does the same check. If it is refused, the approved call does not run, and
  the event says why.
- An agent belongs to an org and has no team or project. The scope of a run comes from the principal
  of its inbox. So the status request names that principal. IAM finds the scope that owns it: the
  team or project of a service account, or the org for all other principals. Each pinned plugin must
  be in the allowed set of that scope **and** in the set of the host's key. The call needs
  `CheckAgentPrincipals` and `PullPlugins`: with `PullPlugins` only, any plugin user could learn facts
  about principals from the answers. A principal of another org gets the same answer as an unknown one.
- A pinned plugin that is outside this set stops the run with a clear error. The host does not start
  the run without the plugin, because the agent would then behave in a different way with no notice.
- A yanked version stops new runs of the agent with a clear error. The operator must pin another one.
- `load_skill` and `read_skill_file` are added when the definition pins a plugin. The author does not
  add them to `tools`. Both only read, so they have the lowest risk tier.
- Scripts run only in the Bash sandbox of SMA-925, and only when the agent has that tool. The host mounts
  the files of the pinned skills read-only at `/skills/<plugin>/`, and `load_skill` gives the model that
  path. The Helikon sandbox can mount only single files today, so part E adds a read-only directory.
- The MCP servers of a plugin are not started in this part. The agent host does not use the MCP
  gateway today. A follow-up covers it.

### 5.7 Client setup

The tenant guide gives these steps. A `just` recipe or an MDM profile can apply them.

- **Git credential:** a credential helper for the gateway host that reads the key.
- **Key for MCP calls:** the client process needs `PAIGASUS_API_KEY` in its environment. The Git
  credential helper does not set it. Without it, we expect that the skills work and the MCP servers of a
  plugin answer 401. This is not measured. A client could also refuse the whole file (§ 9). A server with an upstream credential also needs its `PAIGASUS_UPSTREAM_…` variable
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
- Limits for each org (settings): 200 plugins, 100 versions for each plugin, and 2 GiB of bundles. A
  purged version does not count. A purge removes the blob of the version.
- Metrics: pulls by client and outcome, view renders, cache hits, pack bytes. The client comes from a
  fixed list, never from the raw user agent.
- One log line for each pull: org, key id, view digest, outcome.

## 7. Security

| Threat | Control |
|---|---|
| A CI key publishes a bad skill to everyone | Publish and promote are separate (Q3), and the promote screen shows the files (§ 5.4). This does not help a plugin with `auto_promote`: there a CI key can reach every client. The console shows a warning when an admin turns it on. |
| A plugin makes a client send another secret to an MCP server | The registry names the variable, not the plugin (§ 5.3). |
| A client asks for the objects of another view | Only the caller's own commit is a valid `want` (§ 5.5.3). |
| A key reads a version that nobody reviewed | Only released versions are served or pinned (§ 5.1). |
| A key asks IAM directly for a wider set | IAM takes the key and the scope from the credential (§ 5.4). |
| An agent changes its own skills | The write actions are refused for agent egress (§ 5.4). |
| Many clients fetch after a promote | The view limit, one render for each input, and the rate limit (§ 5.5.2). |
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
- **Isolation:** a property test over random grants. No view has a plugin outside the allowed set,
  and a foreign commit id is refused.
- **Determinism:** the same render input gives the same commit id on two replicas. A change to each
  single part of the input changes the cache key.
- **Agent scope:** a project grant that removes a plugin stops a run for a service account of that
  project, also when the bytes are in the cache. The same agent still runs for the org.
- **Publish:** a table of bad bundles, one for each rule of § 5.2. It includes `skill.md`, a nested
  `SKILL.md`, a duplicate YAML key, a duplicate zip entry, and a name or version that is not the one of
  the request.
- **Direct IAM call:** a project key with a key grant asks IAM for the org scope and is refused. An
  OIDC token on the Git route gives 401.
- **Promote during a fetch:** a promote, a grant change, a yank, a purge and a disabled MCP label
  between `ls-refs` and `fetch`. Only the promote lets the fetch continue. A grant change stops it when
  it removes a plugin of the commit. Also two replicas with different renderer revisions.
- **Release rules:** a version that is not released gives 404 on the bundle route. A backport with
  `auto_promote` does not become current. A yank of the current version does not stop an agent that
  pins an older one.
- **Purge:** after a purge, the bytes are not in the pack cache or in the bundle cache of the host, also
  when no event arrives and the maximum age has passed.
- **Approval:** a yank while an approval waits gives a deterministic end, not "outcome unknown".
- **Load:** a view at the size limit, with many clients at the same time. Model requests must continue.
- **Helikon:** `load_skill` with a scripted model, and a path escape.

## 9. Risks and unknowns

- **Git versions.** The spike used git 2.43.0 only. The tests of § 8 must cover the oldest and the
  newest supported version.
- **M10.** Codex and the MCP key. Settle this first in the Git part, because it changes the renderer.
- **Rollback in the clients.** M4 measured only an update to a higher version. Rollback is the emergency
  path. Measure with M10 if both clients install a lower version.
- **A missing variable.** Measure what each client does when `PAIGASUS_API_KEY` or an upstream variable
  is not set.
- **Interop in CI.** It is not known if the client commands work with no vendor login. Check also if the
  licence of each binary permits its use in the CI of a public repository.
- **TLS.** The measurements used plain HTTP on loopback. The interop tests must use TLS.
- **Other clients.** Cursor, VS Code and others say that they support Agent Plugins, but we have not
  tested if they accept a private Git marketplace.
- **Client changes.** Both plugin systems move fast. The pinned interop test finds a break, and a
  scheduled run with the newest versions gives an early warning.
- **People and keys (Q4).** One key for many people makes the pull log less useful.

## 10. Parts

| Part | Issue | Needs |
|---|---|---|
| A. IAM and contracts: registry, publish, promote, yank, purge, the admin read, and the contract of `CheckAgentPlugins` | SMA-1007 | Gate 1 |
| B. IAM: plugin grants for team, project and key | SMA-1009 | A |
| C. Gateway: read-only Git marketplace, and the variable field of the MCP registry (IAM and contract) | SMA-1011 | A, B |
| D. Consoles: plugins, versions, grants, the review screen, and the form for the variable field | SMA-1012 | A, B, C |
| E. Helikon: `paigasus-helikon-skills`, and a read-only directory in the sandbox | SMA-1008 | Gate 1 |
| F. Agent host: pinned plugins, and the gateway bundle route | SMA-1010 | A, B, C, a Helikon release with E |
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

## 12. Adversarial challenge (2026-12-25)

The verdict was "approve with changes": 3 blockers and 14 major findings. No finding challenged
D1-D7 or Q1-Q6. Revision 7 has the changes. The findings about the current code were checked against
`main` at `3b8fd574`. The findings about the clients and Git were not measured.

These choices are new. Sven approved them on 2026-12-25:

| Id | Choice |
|---|---|
| R1 | Agents and the bundle route accept only a version that was promoted at least one time. |
| R2 | A yank of the current version does not stop agents that pin another version. |
| R3 | Automatic promotion only goes up, and a rollback by hand turns it off. |
| R4 | Purge and delete exist. A purged version and a deleted name cannot be used again. |
| R5 | One org can serve 64 MiB and 10,000 files, and it can store 2 GiB. A promote over the limit is refused. |
| R6 | A key of a service account with an admin role is an exception to the first anti-goal. |
| R7 | `agent_admin` gets `ReadPlugins`. |
| R8 | An agent can run skill scripts in its sandbox, from a read-only mount. |
