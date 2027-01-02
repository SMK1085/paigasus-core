# `@paigasus/gateway-console`

The AI Gateway zone of the Paigasus console. It is a Next.js 16 app, mounted at `/gateway`, that
runs as a standalone server, beside `@paigasus/iam-console` (mounted at `/iam`) in a multi-zone
deployment. It has the login and the console shell. It has these pages:

- **Home** (`/gateway/overview`): the state of the gateway, and "Your projects".
- **Overview** of an organization: the stat cards, "Model access for people" and the Projects list.
- **Models**: the vendor keys, models and grants of an organization (SMA-1019). A team and a
  project have the same page as their Models tab.
- **API keys**: the service accounts of an organization and their keys.
- **Playground** and **Decision trace** of an organization.
- **Usage**, **Spend** and **Logs** of an organization (see below).
- The team page and the project page. Each one has an Overview tab and a Models tab.

The side menu has Home and the pages of the selected organization: Overview, Models, API keys,
Playground, Decision trace, Usage, Spend and Logs. The Models entry shows only when IAM has the
`iam.models` capability. The Usage, Spend and Logs entries follow the gateway (see below). While IAM is degraded, the entry shows as disabled. An organization page has no tabs.

`docs/ops/RUNBOOK-model-credentials.md` section 12 says how to use the Models pages. Design:
`docs/superpowers/specs/2026-09-13-sma-512-gateway-console-design.md`,
`docs/superpowers/specs/2026-09-18-sma-636-gateway-org-project-settings-design.md`,
`docs/superpowers/specs/2026-12-22-sma-1019-models-page-design.md` and
`docs/superpowers/specs/2026-12-28-sma-1093-console-nav-frame-cards-design.md`.

## Run it locally

`next dev` cannot start this app on its own: nine environment variables have no default, two of them
are schema-enforced `https` URLs, and the app calls a real OIDC provider, an IAM gRPC endpoint and
two service-info endpoints. The dev stack supplies all of it:

```bash
pnpm --dir ts dev:stack
```

It starts a fake IdP, a fake IAM, a fake gateway, a fake agent host, a TLS terminator and a Redis
container, then runs the three console zones under `next dev` and prints the URLs to open, for example
`https://127.0.0.1:8443/iam`. With two zones, startup took about 9 seconds and shutdown about 6. **Docker is
required**, and `PAIGASUS_SESSION_STORE` is forced to `redis`: `createAuthRuntime` refuses the
memory store once `PAIGASUS_ZONES` names more than one zone. Accept the self-signed certificate
once for each of the two origins it uses: the terminator on port 8443, and the fake OIDC provider
on port 8444, where login redirects — both ports are fixed, so each exception persists across runs.
Hot reload works: the terminator tunnels the WebSocket. A restart logs you out, because Redis is
new each run. On shutdown the command restores `next-env.d.ts` and removes the
`AGENTS.md`/`CLAUDE.md` files Next generates, so it leaves the working tree as it found it.

## Rules that the code depends on

- Every file in `lib/` starts with `import 'server-only'`. A client component that imports one fails the build.
- Relative imports in `app/`, `lib/` and `proxy.ts` have no file extension (Turbopack, see `CLAUDE.md`).
- No page skips its IAM call because `mayI()` said no. `mayI()` (`@paigasus/console-core`'s `authorize.ts`) only hides a button, a section or a nav entry. IAM decides.
- No code under `app/(approval)` calls `callIam` or reads `requestPath`. They log the request path, and on the approval route the path holds the token. Use `callAgents` (`lib/agents.ts`). It logs the event `agents.call_failed` with no path and no token.
- No `NEXT_PUBLIC_` anywhere (`repo:next-public-free`). Every deployment value is read at request time.
- A table is a `DataTable` of `@paigasus/ui/data-table`. Its columns are in a `'use client'` definition file, `app/_components/<name>-table.tsx`. The client parent holds the state and passes callbacks in `context`. A detail area mounts again when the grouping or the filter changes, so it holds no state that must stay. `GrantPanel` is the accepted exception: it loads its list again. A table shows its own pager, so the card has no footer for it.

## Environment

The image reads these variables at the first request. A parse failure stops every request.

| Group     | Variables                                                                                                                                                                                                                                                                           |
| --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Zone      | `PAIGASUS_ZONE=gateway`, `PAIGASUS_ZONES` (JSON, the same in every zone)                                                                                                                                                                                                            |
| Auth      | the `authEnvShape` keys (`ts/packages/paigasus-auth/README.md`). `PAIGASUS_SESSION_STORE=redis` is **mandatory** in a multi-zone deployment: `@paigasus/auth`'s `createAuthRuntime` throws on `memory` when `PAIGASUS_ZONES` names more than one zone.                              |
| Discovery | `PAIGASUS_SERVICES` (JSON; must carry **both** an `iam` and a `gateway` entry — `lib/config.ts` refuses a map missing either one), optional `PAIGASUS_DISCOVERY_*_MS`                                                                                                               |
| IAM       | `PAIGASUS_IAM_GRPC_URL` (IAM's gRPC address: absolute `http:` or `https:`, no credentials, no query, no fragment)                                                                                                                                                                   |
| IAM CA    | optional `PAIGASUS_IAM_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of IAM's gRPC certificate. Read the section below.                                                                                                                                                 |
| Agents    | `PAIGASUS_AGENTS_GRPC_URL` (optional; the agent host gRPC address of ApprovalService: absolute `http:` or `https:`, no credentials, no query, no fragment. Unset: the approval page says that approvals are not available)                                                          |
| Agents CA | optional `PAIGASUS_AGENTS_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of the agent host's gRPC certificate. Read the section below.                                                                                                                                   |
| Usage     | optional `PAIGASUS_GATEWAY_GRPC_URL` (the gRPC address of the gateway `UsageService`: absolute `http:` or `https:`, no credentials, no query, no fragment. Unset: no menu entries "Usage", "Spend" and "Logs", no tab "Usage", and the usage pages say that usage is not available) |
| Usage CA  | optional `PAIGASUS_GATEWAY_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of the gateway's gRPC certificate. Read the section below.                                                                                                                                     |

### `PAIGASUS_IAM_GRPC_CA_PATH`

Set it when IAM serves gRPC over TLS with a certificate of a private CA. The value is an absolute path to a PEM file with one or more certificates. The console gives TLS the certificates only, not the comments of the file.

- The CA **replaces** the default trust for the IAM connection. It applies to no other connection.
- With no variable, the console trusts the default roots of Node.js and `NODE_EXTRA_CA_CERTS`.
- Use it only with an `https:` value of `PAIGASUS_IAM_GRPC_URL`. With an `http:` value, the config parse succeeds, but each IAM call fails.
- The empty value is not permitted. To trust the default roots, do not set the variable.
- The console reads the file at the config parse and keeps the certificates. Restart the console after a change of the CA.

When the parse fails, the console is not ready, and the readiness probe logs only `readiness.runtime_failed`. Call `/gateway/healthz` one time: it answers 500, and the log then names the variable, but not the cause. The possible causes are:

- The value is empty or is not an absolute path.
- The file does not exist or cannot be read.
- The file holds no certificate, or it holds a certificate that cannot be read or is cut.
- The file holds a PEM block with a label other than `CERTIFICATE`, for example `TRUSTED CERTIFICATE`.
- The file holds the text `PRIVATE KEY`, also in a comment.

### `PAIGASUS_AGENTS_GRPC_CA_PATH`

Set it when the agent host serves gRPC over TLS with a certificate of a private CA (`[grpc_tls]` of the agent host). It follows each rule of `PAIGASUS_IAM_GRPC_CA_PATH` above, for the connection to `PAIGASUS_AGENTS_GRPC_URL` only. The CA of IAM does not apply to the agent host, and this CA does not apply to IAM. If one CA signs both certificates, set both variables.

### `PAIGASUS_GATEWAY_GRPC_CA_PATH`

Set it when the gateway serves gRPC over TLS with a certificate of a private CA. It follows each rule of `PAIGASUS_IAM_GRPC_CA_PATH` above, for the connection to `PAIGASUS_GATEWAY_GRPC_URL` only. The CA of IAM does not apply to the gateway, and this CA does not apply to IAM or to the agent host.

See `.env.local.example` for a working set of values for `next dev`.

## The usage and spend pages

`/gateway/orgs/<org>/usage` shows the requests and the tokens of an organization. `/gateway/orgs/<org>/spend` shows the cost of them. A team and a project have the tab "Usage" (`…/teams/<team>/usage`, `…/projects/<project>/usage`), which shows both for that scope. All four need a gateway that advertises `gateway.usage` and `PAIGASUS_GATEWAY_GRPC_URL`. Without one of them, the menu has no entry, a team and a project have no tab, and a direct URL says that usage is not available and makes no usage call.

### Calls of one render

| Page                                        | IAM calls (the head)                         | Usage calls                         | More                 |
| ------------------------------------------- | -------------------------------------------- | ----------------------------------- | -------------------- |
| `/orgs/<org>/usage`                         | `GetOrganization` 1                          | `GetUsageReport`, `ListUsageFacets` | none                 |
| `/orgs/<org>/spend`                         | `GetOrganization` 1                          | the same two                        | `BatchGetUsers` 0, 1 |
| `/orgs/<org>/teams/<team>/usage`            | `GetTeam` 1, `GetOrganization` 1             | the same two                        | none                 |
| `/orgs/<org>/projects/<project>/usage`      | `GetProject`, `GetTeam`, `GetOrganization` 1 | the same two                        | none                 |
| Head refused or missing, or no usage at all | as above, or less                            | none                                | none                 |

The layout makes its own calls (the organization switcher and the principal). The console waits 15 s for a usage call, because the worst case of the gateway is 14 s. Two cases change the usage calls of the table:

- A filter that the console refuses: the `ListUsageFacets` call only. A refused date range has the lists of the last 90 days.
- A team or a project in the query of an organization page, when the caller has only the own view of the organization: a second `ListUsageFacets` call for that team or project.

`BatchGetUsers` gives the email of each person in the table "By user" of the Spend page. The page makes no call when each row has a name, in the own view, and when there are no requests. When the call fails, the row shows the PRN.

### Rules

- The gateway selects the view. A member sees their own calls only, on the organization pages. The pages and the tab ask no `mayI()`, because IAM writes an audit record for each question that it denies.
- The tab "Usage" of a team or a project is for an administrator. The console reads the role grants of the caller, which the shell lists already. It shows the tab for `platform_admin`, `org_admin` of the organization, `team_admin` of the team, and `project_admin` of the project. When the console cannot list the grants, it shows the tab, and the gateway decides. A policy that gives `ReadUsage` with no role grant gives no tab; the direct URL still works. A member who opens the direct URL gets the 403 view.
- The Spend page asks for the rows with the highest cost. The other pages ask for the rows with the most requests.
- A failed report says why: too many requests at the same time, no answer of the permission check, a query that took too long (use a shorter time range), or no answer in time. When no answer tells the view, the page shows the filter bar of the own view, without the line of a member.
- A missing price is never $0. A value is a sum of priced requests only. When no request of the period has a price, no bucket of the chart has a value, as the card "Spend" has none: the chart then says "No price", or "No data" when no request used tokens. Else a bucket with no sum has no value when a request in it has no price, and is $0 when nothing in it has a cost. A spend cell gets "est." only when the part of it from estimated requests is above 0.
- The tab has no table by user, and a project has no table by project: a call of a signed-in person has no team and no project.
- The Spend page has no ranking chart of the models: the table "By model" shows the same numbers.
- The filter bar is a GET form, so each view has a URL. All times are UTC.

## The logs pages

`/gateway/orgs/<org>/logs` shows the single requests of an organization, newest first, 50 for each page. `/gateway/orgs/<org>/logs/<record>` shows one request. A team and a project have the same two pages below their own path. The action "Logs" on the tab "Usage" of a team or a project opens them and keeps the range and the filters. They need the same gateway capability and `PAIGASUS_GATEWAY_GRPC_URL` as the usage pages.

| Page                                  | IAM calls (the head)                         | Usage calls                           | More                 |
| ------------------------------------- | -------------------------------------------- | ------------------------------------- | -------------------- |
| `/orgs/<org>/logs`                    | `GetOrganization` 1                          | `ListUsageRecords`, `ListUsageFacets` | `BatchGetUsers` 0, 1 |
| `/orgs/<org>/teams/<team>/logs`       | `GetTeam` 1, `GetOrganization` 1             | the same two                          | none                 |
| `/orgs/<org>/projects/<project>/logs` | `GetProject`, `GetTeam`, `GetOrganization` 1 | the same two                          | none                 |
| `/orgs/<org>/logs/<record>`           | `GetOrganization` 1                          | `GetUsageRecord`                      | `BatchGetUsers` 0, 1 |
| A record of a team or a project       | as for its list                              | `GetUsageRecord`                      | none                 |

A filter that the console refuses makes the `ListUsageFacets` call only. A team or a project in the query of the organization page can add a second `ListUsageFacets` call, as on the usage pages.

### Rules of the logs pages

- The gateway selects the view, and the pages ask no `mayI()`. A member sees their own calls only, on the organization pages. A caller with no right gets the 403 view.
- A record that does not exist, that is not in the view, or that the gateway removed gets one 404 view. The gateway authorizes the scope before it reads the ID. A value in the URL that is not a UUID is 404 with no usage call.
- A list of one page is not the full range: "Older" gives the next page. The link holds `pageToken` and, for a preset range, `at` (the end of the range). A link that the gateway or the console does not accept says "This page link is not valid any more."
- The gateway removes single requests after the record retention (default: the current month and the 3 months before it). The page shows no date. It shows one general line when the range starts more than 31 days ago.
- The list shows the loss note of the gateway. The record page has no loss note.
- "System calls" lists the calls of the tool policy judge. A member sees none of them. `docs/ops/RUNBOOK-gateway-usage.md` § "Judge calls" says what a record holds.
- The record page of a user call has the link "Show the judge calls of this request" in the card "References". It opens the system calls with the request ID, on the UTC day of the record and the next day. The page makes no read to count them, so the list can be empty. The own view has no such link.
- The parent record of a judge call can be absent. The link "Parent call" then gives "Request not found", and a line below the card says why.
- `docs/ops/RUNBOOK-gateway-usage.md` § "The Logs pages" has the filters with no index and what to do when a query is too slow.

### Links from Usage and Spend

A name in the tables "By model", "By API key", "By team" and "By project" opens the list with the range and the filters of the page, plus the value of the row. The Spend page also has the link "Show the requests with no price" when a request has no price. There is no link for a row "By user" (the list has no person filter), for the card "Failed", for "Other", or for a value with no ID or name. A model name that occurs in two rows, or that is longer than 128 characters, gets no link. A report table holds the first 10 rows, and "Other" holds the rest. When the table "By model" has the row "Other", no model has a link, because "Other" can hold a second model with the same name and the list filters by the name. The other tables filter by an ID, so "Other" does not change their links. In the own view, only model rows and the link for the requests with no price show. A team or a project cannot be deleted, only archived. The row of an archived team or project keeps its link, and the link opens its requests. An ID in the URL that IAM does not know gets the 403 view. The runbook says when the list can differ from the row.

## The approval page

A human decides a deferred agent tool call on `/gateway/approvals/<token>`. The agent host sends the link.

- The route is in the `(approval)` group. The group needs only a session. It does not need an IAM permission. The agent host checks the owner.
- The page has no navigation entry.
- The layout reads `optionalSession()` and never redirects. Only the page redirects, with `returnTo` set to the approval path. The user returns to the approval page after sign-in, not to `/gateway/`.
- A server action cannot redirect inside the base path. It reads the session with `optionalSession()` and returns a `relogin` state with a sign-in link back to the approval path.
- The page checks the token shape first. A token of the wrong shape shows the invalid-link text and makes no call. A deployment with no `PAIGASUS_AGENTS_GRPC_URL` shows the not-available text.
- The page and the action show fixed texts and never a message from the agent host:
  - `Approvals are not available in this deployment.`
  - `This approval link is not valid.`
  - `Only the owner of this agent inbox can decide.`
  - `This request expired. The agent did not run the tool.`
  - `This request is closed. The agent did not run the tool.`
  - `This request was approved at <decidedAt>.` and `This request was denied at <decidedAt>.` They also show when a repeated decision finds a row whose state is no longer `decided` or `executing`.
  - `This request is closed. It cannot be decided now.` It shows when a decision is refused as closed and the page cannot read the stored row.
  - `This request was approved.` and `This request was denied.` They show instead of the timed texts when the decision time cannot be read.
  - `Unknown` shows as the expiry value when the expiry time cannot be read.
  - `You approved this request. The agent continues the run.` and `You denied this request. The agent does not run the tool.`
  - `Your session ended. Sign in again to decide.`
  - `The approval service is not available. Try again later.`
  - `Choose Approve or Deny.`
- `proxy.ts` sets `Referrer-Policy: no-referrer` and `Cache-Control: no-store` for every path under `/approvals/`, the sign-in redirect included. Next sets its own `Cache-Control` on a dynamic page, so the proxy sets both headers.
- No code under `app/(approval)` logs a path or the token. It uses `callAgents`, never `callIam`. A structure test holds this rule. The ban also covers the four shared approval files: three in `@paigasus/ui` (`src/approval/`) and `approval-view.ts` in `@paigasus/console-core`.

## Commands

Every command below goes through Moon, which resolves its tools from the proto shims. A
non-interactive shell does not have them on `PATH`, and the command then runs the globally pinned
tool or none at all. Export them once per shell first:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
```

| Task                                       | Command                                 |
| ------------------------------------------ | --------------------------------------- |
| Build (asserts the standalone `server.js`) | `moon run gateway-console-ts:build`     |
| Unit and integration tests, Tailwind guard | `moon run gateway-console-ts:test`      |
| Browser tier                               | `moon run gateway-console-ts:test-e2e`  |
| Type check                                 | `moon run gateway-console-ts:typecheck` |

Only the browser tier needs Docker or a live service. The browser tier now holds a two-zone
Playwright project (see below). The two projects share one Moon task,
`gateway-console-ts:test-e2e`. So a run with no Docker daemon also loses the single-zone rows, not
only the two-zone ones. There is no skip hatch. A run fails loudly when Docker is unreachable,
instead of reporting green having proved nothing.

## Test tiers

- **Unit and integration** (`tests/unit`, `tests/integration`, vitest). The integration tests talk real gRPC to an in-process fake IAM and a fake gateway and a fake `ApprovalService` (`@paigasus/console-core`'s `testing/fake-iam.ts`, `testing/fake-gateway.ts` and `startFakeAgents` from `@paigasus/console-core/testing`).
- **Browser** (`tests/e2e`, Playwright). `gateway-console-ts:test-e2e` runs four Playwright projects, selected by file name:
  - **`single-zone`** — a production build runs through the standalone server behind an in-process TLS terminator, with the fake IAM, a fake gateway and a fake HTTPS IdP. The session store is `memory`, so the zone map holds one zone. It covers rows R1 through R7, plus R4b, a second capability case that pairs with R4, and rows R13 through R20 for the organization page, the project page and the API keys page (SMA-636, SMA-1095), row R29 (the streaming-off composer), and R31 for the key tool grant of SMA-917. It also covers rows R40 through R43 (SMA-1095): the API keys page answers 403 (R40) or 404 (R41), each organization entry of the side menu opens its page (R42), and an old `?sa=` link ends on the API keys page (R43). `models.spec.ts` covers the Models pages without the real gateway, in rows R32 through R34 (SMA-1019). `tables.spec.ts` opens each page with a table and makes sure that the 7 tables hydrate with no error, in row R46 (SMA-1138). `usage.spec.ts` covers the Usage page in rows R47 through R49 (SMA-1149), the Spend page and the tab "Usage" of a project in rows R50 through R52 (SMA-1150), and the Logs pages in rows R61 (SMA-1162) and R62 (SMA-1163).
  - **`two-zone`** (SMA-512 pull request 4) — a worker fixture starts a `redis:8-alpine` container (the first container this repository starts this way), both apps' standalone servers (`iam-console` and `gateway-console`), and one TLS terminator that path-routes to both. The session store is `redis`, so a session set on one zone is visible on the other. It covers rows R8 through R12, and row R21 for the organization page (SMA-636). Together they prove the cross-zone session, the gateway zone's isolation from an IAM-only session, and that the two apps' static chunks do not collide under one origin.
  - **`playground`** (SMA-635) — the REAL `paigasus-gateway` binary, built from the commit under test by `paigasus-gateway-rs:e2e-bin` (never cached), configured only through `GATEWAY_*` variables, with its own fake IAM and a mock OpenAI server that the test controls step by step. No container. It covers rows R22 through R28: chunk-by-chunk streaming with the gateway's own `auth=oidc` log line, Stop, the `insufficient-permissions` deny, the self-query wiring, the 401 without a session, a failure inside a record, and the token-leak scan of the chat route, and row R30 for the model-access grant of SMA-676. `playground-models.spec.ts` covers the Models pages with the key test, and the leak scan of the vendor key, in rows R35 through R39 (SMA-1019), and the setting "Ask for usage in chat streams" in row R53 (SMA-1155). The fake IAM is not Cedar: the rows prove the wiring, not the decision.
  - **`usage-gateway`** (SMA-1159) — the REAL `paigasus-gateway` with its usage listener (gRPC with TLS) and the REAL `paigasus-iam` binary (`paigasus-iam-rs:e2e-bin`), with two Postgres containers. The OIDC provider and the model vendor are the only fakes. The setup makes the tenancy through the HTTP API of IAM, and each usage record comes from a real chat call. It covers rows R54 through R60 and R63 through R69. R63 through R69 prove the Logs pages: the view of an administrator, the own view of a member, one 404 for a foreign and an unknown record, a team administrator, an "Older" link, the links from Spend, and the links of an archived team. Rows R54 through R60: the view of an organization administrator, the order of the rows on the two pages, the own view of a member, a team PRN with the organization of another tenant, no denial record from the pages of a member, usage with no `grpc_addr`, and a stopped usage store. It needs Docker.

  Each row is one test. `tests/unit/e2e-rows.test.ts` holds the full row list (R1–R7, plus R4b and R7's 403 control, then R8–R12, then R13–R21 for the settings pages of SMA-636, then R22–R29 for the playground of SMA-635 (R29, the streaming-off composer, is in the single-zone project), then R30 for the model-access grant of SMA-676, in the playground project, then R31 for the key tool grant of SMA-917, in the single-zone project, then R32–R39 for the Models pages of SMA-1019, then R40–R43 for the pages and the side menu of SMA-1095, in the single-zone project, then R44 and R45 for the 404 views of SMA-1111, in the single-zone project, then R46 for the data tables of SMA-1138, in the single-zone project, then R47–R49 for the Usage page of SMA-1149 and R50–R52 for the Spend page and the Usage tab of SMA-1150, in the single-zone project, then R53 for the setting that asks for usage of SMA-1155, in the playground project, then R54–R60 for the usage pages with the real gateway and the real IAM of SMA-1159, in the usage-gateway project, then R61 and R62 for the Logs pages of SMA-1162 and SMA-1163, in the single-zone project, then R63–R69 for the Logs pages and the links from Spend with the real gateway and the real IAM of SMA-1164, in the usage-gateway project). It fails when a row is missing, duplicated, or renamed.

## Known limits

- Acceptance criteria 1 and 2 (the two-zone properties) are now proved by the `two-zone` Playwright project above (SMA-512 pull request 4). Row R8 proves AC 1: a session from the IAM zone carries into the gateway zone with no second authorization. Row R10 proves AC 2: a cold login at the gateway zone works with zero connections to `iam-console`.
- Acceptance criterion 3 is delivered by SMA-635: the side menu links to `/gateway/orgs/<org>/playground`, which streams a chat completion through `POST /gateway/api/chat` with the user's own bearer. A person needs the `gateway_user` role on the organization. An organization admin grants and revokes it for a person in the "Model access for people" section of the organization page (SMA-676). The playground shows "You need the gateway_user role on this organization" until then. `org_admin` alone does not hold `InvokeModel`.
- A grant or a revoke of `gateway_user` is not immediate on every IAM replica (SMA-676 spec §9). A replica with the memory cache can keep the old decision for about 31 s. A person just revoked can still call models for up to about 31 s, and a person just granted access can still see "You need the gateway_user role on this organization" in the playground for the same span.
- The gateway has no rate limit and no spend budget. The playground opens model spend to every person who holds `gateway_user` (SMA-635 spec §9).
- The API keys page lists the service accounts that the organization owns, and their API keys. The project page does the same for a project (SMA-636). An account that a team owns is not visible in this zone, so an organization admin has no complete list of live keys here.
- Creating a service account makes two IAM calls, not one atomic call. A failed `gateway_user` grant leaves an account that cannot call models until someone uses "Allow model calls".
- An account that got `gateway_user` outside the console, at an ancestor scope, shows "Can call models: Yes". The console cannot show where the grant comes from.
- There is no "Stop model calls" control: `RevokeRole` needs a grant id, and the service-account panel does not read the account's grants. Archive the account or revoke its keys instead.
- After an archive, IAM evicts the account's keys from its API-key cache. How fast every IAM replica stops accepting them depends on IAM's cache configuration, which the console does not check.
- The error views, the organization switcher and the Tools panel are in `@paigasus/app-shell` (SMA-1111). Each app keeps short adapters: `page-error.tsx`, `section-error.tsx`, `error-tail.tsx`, `form-error.tsx` and `error-copy.ts`. `node-status.ts` is a copy of the file in iam-console. Nothing gates a divergence of these files.
- The organization page makes one `ListProjects` call per shown team (at most 50, at most 8 in flight). The stat cards add one `ListServiceAccounts` call. With `iam.models` they also add one `ListModels` call and, for a person who can read the vendor keys, one `ListModelCredentials` call. To decide this, the Vendor keys card asks IAM the `ManageModels` question (on an archived organization, a "No" is followed by `RestoreOrganization`). Row R19 counts the calls of one render; nothing measures their latency against a real IAM.
- The Service accounts card and the Teams card show at most 50. Then they show "50+". The Projects card counts at most 50 projects of each shown team. It adds "+" when more teams or projects exist.
- The Teams card and the Projects card have no number when `ListTeams` fails or one `ListProjects` call fails. The card then shows "No access" or "Not available".
- The side menu is the way to the Playground page and the Decision trace page. Both entries are disabled while the gateway is degraded.
- With JavaScript off, the organization page, the project page and the API keys page are read-only: every mutation control renders after hydration.
- The organization switcher runs `myScopes()` on every console page render — one `WhoAmI` (SMA-632), one `ListRoleGrants` walk and up to 50 tenancy reads. The cost is not measured, and this zone pays it independently of `iam-console`, which pays the same cost.
- A lost `cache()` memoization inside `lib/console.ts` (there must be exactly one `createConsoleRuntime()` call) is observable only in the browser tier, and this app ships that rule today with no automated control behind it.
- A stopped zone app is invisible to ADR-0020 discovery: discovery probes services, not zone apps, so a zone whose app is down still renders an _available_ nav entry pointing at a dead route. A later ingress layer is where that would be caught.
- The `absent` gateway state is covered only at the unit tier: `lib/config.ts` refuses to parse a `PAIGASUS_SERVICES` map with no `gateway` entry, so the integration tier cannot reach that branch.
- The console cannot see a supported-API value that IAM hides behind a non-OpenAI credential (SMA-996). An edit that moves the model to an OpenAI key replaces the stored value: the form then selects `Chat Completions and Responses`. The value has no effect while the credential is not of the OpenAI family.
- The presentation-copy table (`app/_components/error-copy.ts`) stays per zone: `iam-console` keeps its own table, worded for IAM, and nothing gates the two tables against each other. That is intended.
- Some server composition code is a copy of code in `iam-console`, and nothing in the repository gates a divergence between the two copies. See spec § 13 for why this is recorded rather than extracted. SMA-1111 moved the shared views to `@paigasus/app-shell`.
- This app loads `@paigasus/kernel` through its WASM binding, on the server too (SMA-634, ADR-0022). The napi binding cannot load in a Next build: pnpm installs a `file:` target once, at install time, by the package's `files` allowlist, and Turbopack refuses a `link:` symlink whose target is outside its root. So the kernel's `.` export is the wasm entry under every condition, and `@paigasus/kernel/napi` stays reachable for the kernel's own tests alone. `rs/crates/bindings/paigasus-wasm/paigasus_wasm_bg.wasm` and its four glue files are COMMITTED, written only by `moon run paigasus-kernel-ts:generate-wasm`, and held to the Rust source by a four-check drift gate. A wasm that cannot load 500s EVERY `(console)` page, not only the PRN pages.
- Row R16's token-exposure scan cannot read two classes of response, and both are excluded from the row's residue check on purpose: a prefetch response the router issues but the interceptor could not buffer (an unbuffered prefetch), and a 3xx redirect, whose body Playwright's `Response.body()` refuses to read. Every response header, a redirect's included, is still scanned. This is the honest limit of spec § 7.2 row 4, not a gap the row hides.
- A successful key issue revalidates the API keys page or the project page (plan SPEC DEVIATION 8). The token panel survives a revalidated section that turns into an error or a denial, but not a page-level error: if `GetOrganization` or `GetProject` fails on that render, the whole page is replaced and the token is lost.
- Breadcrumb links use the default prefetch, because `@paigasus/app-shell`'s `Breadcrumbs` takes no `prefetch` option. For a `project_admin` with no access to the organization, every project page view prefetches a 403 render of the organization page.
