# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. The version source is the `version` field of this app's
`package.json`. release-plz does not process this app (SMA-688, spec D1).

## [0.14.0] - 2027-01-02

### Added

- The page of a model request has the link "Show the judge calls of this request" (SMA-1174, #856). A member who sees only
  the own requests has no such link.
- Notes on the page of a judge call about its key, team and project, and about the link to the parent call (#853, #856).

### Changed

- A judge call has its own price note and no cost lines (SMA-1172, #853).
- An API key with no account name shows its prefix in the tables of the Usage and Spend pages and in the
  filter (#853).
- The mark "system" in the Logs table is on its own line. The list of the system calls does not show it (#853).

### Upgrade notes

- No setting must change. Only gateway 0.17.0 or later writes the records of the judge calls. Before the first record, the
  list of the judge calls is empty.

## [0.13.0] - 2027-01-01

### Added

- The page "Logs" of an organization lists the single model requests, newest first, with filters (SMA-1162, #844). A member
  sees only the own requests.
- A page for one request with the model, the caller, the tokens, the cost and the references (SMA-1163, #847).
- The same pages for a team and for a project, with the action "Logs" in the header of the tab "Usage" (#847). A member
  with no right to read the usage of the team or project gets the 403 page there.
- Links from the tables of the Usage and Spend pages to the requests behind a row (SMA-1164, #849). The table "By user" and a row
  "Other" have no links, and also the table by model when it has the row "Other".

### Changed

- The tables of the Usage and Spend pages show each name on one line. The full text is in the title (#849).
- The usage pages accept a model name of at most 128 characters, as the gateway does (#844).

### Upgrade notes

- The Logs pages use the same settings as the Usage page: gateway 0.15.0 or later with usage on and `grpc_addr` set, and
  `PAIGASUS_GATEWAY_GRPC_URL`. No new setting is necessary.

## [0.12.0] - 2027-01-01

### Added

- The Usage page reads the data of the gateway (SMA-1159, #843). It needs gateway 0.15.0 with usage on and `grpc_addr`
  set, and the setting `PAIGASUS_GATEWAY_GRPC_URL`. The Helm chart sets it with `zones.gateway.backend.grpcUrl`, and
  the CA with `zones.gateway.backend.grpcTls.caBundle`. Without them, the console shows no usage or spend pages.
- The page `/orgs/[org]/spend` with the spend of an organization, and the tab "Usage" of a team and of a project (SMA-1150,
  #834). A member sees only the spend of the own calls. The tab is for administrators.
- The checkbox "Ask for usage in chat streams" in the model form, for keys of the OpenAI family (SMA-1155, #835). It needs
  IAM 0.17.0. **With an older IAM, the checkbox shows, but IAM does not store the value and gives no error.**

### Changed

- The tables of the Spend page have their rows by cost (#843).
- A usage call has a time limit of 15 seconds, and the common errors have a clear message (#843).

### Upgrade notes

- Deploy IAM 0.17.0 and gateway 0.15.0 first.
- Without the chart, an address that the console cannot parse makes each page of this console answer 500. The chart
  refuses such an address.

## [0.11.0] - 2026-12-31

### Added

- "Group by" in the tables of the vendor keys, the models, the granted models, the available models and the people with
  model access (SMA-1138, #825). A value that the page does not know is in the group "Not known".
- The models can sort by the API, and the people with model access can sort by the membership (#825).
- The page `/orgs/[org]/usage` with the requests and the tokens of an organization (SMA-1149, #828). A member sees only
  the own calls. **No gateway version serves the usage data yet,** so the page says that usage is not available, and the
  side menu has no entry "Usage" without the first setting below.
- The optional settings `PAIGASUS_GATEWAY_GRPC_URL` (the gRPC address of the usage service of the gateway) and
  `PAIGASUS_GATEWAY_GRPC_CA_PATH` (the CA file for this connection) (#828). Do not set them yet. The Helm chart has no
  value for them.

### Changed

- All tables use the shared table of the three consoles (SMA-1138, #825). The pager of the service accounts is directly
  below the table. A page after the end of a list shows "No more rows."
- An empty value is last in both sort directions. The count of a filter says "N of M match" (#825).
- A person who cannot revoke an API key does not see the empty column "Revoke" (#830).
- A change of the grouping closes nothing, but an open "Grants" panel loads its list again. Input in the panel that is
  not saved is lost (#825).

## [0.10.1] - 2026-12-31

### Fixed

- The controls of a form or a dialog work as soon as it shows a refusal: vendor keys, models, model access and service
  accounts (SMA-1113, #803).
- The browser does not put a saved password into the field of a vendor key (#821).
- A confirm dialog that is taller than the screen scrolls (#818).

### Changed

- Dependency updates, with radix-ui 1.10.1 (#809).

## [0.10.0] - 2026-12-30

### Added

- The tables of models, vendor keys and people with model access can sort. A filter shows above 10 rows (SMA-1113,
  #782).

### Changed

- Buttons, dates, confirm dialogs and error pages have one form in the three consoles (SMA-1113, #782). Each date shows in
  UTC, for example `29 Dec 2026, 15:24 UTC`. Each destructive action asks for a confirmation in a dialog that names the
  object. A short message shows after a change that closes its form or dialog. The pages have their own tab titles.
- The console has its own 404 page (SMA-1111, #778).

### Fixed

- A page does not show a healthy service as "not answering" when a discovery record expires during a probe (SMA-1126,
  #790).
- A breadcrumb does not load its page before a click, and a name from a user in a breadcrumb cannot change the order of
  the text around it (SMA-1109, #775).

## [0.9.0] - 2026-12-29

### Added

- A side menu for the selected organization: Overview, Models, API keys, Playground and Decision trace
  (SMA-1095, #753).
- The page `/orgs/[org]/keys` for the service accounts and API keys of an organization. An old address with `?sa=`
  on the organization page redirects there.
- The optional variable `PAIGASUS_AGENTS_GRPC_CA_PATH` (SMA-1064, #758): an absolute path to a PEM file with the CA
  of the agent host gRPC certificate. The console trusts only this CA for the connection to the agent host. Without
  the variable, nothing changes. A console that cannot use the file stays NotReady. See
  `docs/ops/RUNBOOK-chart.md` section 14.

### Changed

- The organization page is an overview with count cards. It has no tabs. "Create service account" opens in a dialog.

## [0.8.0] - 2026-12-27

### Added

- The optional variable `PAIGASUS_IAM_GRPC_CA_PATH` (SMA-972, #731): an absolute path to a PEM file with the
  CA of the IAM gRPC certificate. The console trusts only this CA for the connection to IAM. Without the
  variable, nothing changes. A console that cannot use the file stays NotReady. See
  `docs/ops/RUNBOOK-chart.md` section 13.

## [0.7.1] - 2026-12-27

### Changed

- The help text of the field "Supported API" now says that agents can use a model that supports only the
  Responses API. An operator must turn on the Responses route in the gateway (SMA-1033, #729).

## [0.7.0] - 2026-12-25

Deploy IAM 0.10.0 before this version. An older IAM does not store the supported API.

### Added

- The models table shows the supported API of each OpenAI-family model, and the model form has the field
  "Supported API" (SMA-996, #720). The field shows only for an OpenAI-family key.
- When IAM holds a value that this console does not know, the form offers "Keep the stored value" (#723).

### Changed

- The text "Agents can use only Anthropic models today." is removed. Agents need agent host 0.9.0 to use
  an OpenAI-family model.
- Dependency updates, with Next 16.5.3 and a new distroless Node.js base image (#682, #702).

## [0.6.0] - 2026-12-23

Deploy IAM 0.9.0 before this version. The key test needs gateway 0.7.0.

### Added

- The Models tab for each organization, team and project (SMA-1019, #713). An administrator adds,
  replaces, disables, enables and deletes vendor keys. The console never shows a clear key. An
  administrator also adds, edits, disables, enables and deletes models, and gives a model to a team or a
  project. A normal member sees the models, but no vendor keys and no controls. See
  `docs/ops/RUNBOOK-model-credentials.md` section 12.
- The key test. The console tests a key after "Add a key" and "Replace key", and with the button "Test".
  It needs the capability `gateway.credential.test` of the gateway. Without it, the button is absent.
- Without the capability `iam.models`, the tab says that IAM has no gateway public key.
- A page for each team, and tabs on the organization, team and project pages.

### Changed

- A confirmation step moves the keyboard focus to its buttons, and a cancel moves it back. A screen
  reader reads the question. This applies also to the pages for service accounts, tool grants and
  people.

### Security

- The login redirect of the approval page does not put the approval token in the login URL (SMA-974,
  #703). The proxy keeps the return target in the cookie `__Host-pgs_rt` for 30 seconds. The "Sign in
  again" link still holds the target in its query.

## [0.5.1] - 2026-12-22

### Fixed

- On the approval page, after a decision, the focus moves to the result text (the outcome or the
  failure), so a screen reader reads it (#675). A user who moved the focus to another control keeps
  it there.

## [0.5.0] - 2026-12-19

The published image was built from commit ee080348. It also contains #669 and #670.

### Added

- The console remembers the last organization (SMA-975, #670). When the user opens the AI Gateway
  overview or another page with no organization in the path, the switcher shows the remembered
  organization. A switch to another console, such as IAM, the AI Gateway or Agents, keeps the
  organization and opens its page.
- The console switcher shows the Agents console, and links to its overview. A deployment with no `agents` zone in the zone map shows the same entries as before (SMA-799).
- The approval page `/gateway/approvals/<token>` (SMA-795, #651). A person approves or denies a
  deferred agent tool call there. The agent host sends the link. The page needs a session. The
  agent host checks that the person owns the agent inbox. It has no navigation entry. The new
  optional key `PAIGASUS_AGENTS_GRPC_URL` is the gRPC address of the agent host. Without it, the
  page says that approvals are not available.
- The tool grant panels for a team, a project and an API key (SMA-917, #660). A person with
  `ManageToolGrants` selects the tools that an API key under this level can call. A person with
  `ReadToolGrants` sees the grant. The panel shows a notice when IAM does not enforce the grant
  (organization mode `off` or `log_only`, or no live tenant policy set). IAM 0.7.0 or newer is
  necessary. Set an API key grant only when every gateway is 0.5.0 or newer. Gateway 0.4.0 does
  not send the API key to the policy, so the rule of one key grant gives an error, and the gateway
  denies the tool calls of the whole organization.
- The tool grant panel of an API key shows who saved the grant: "You", or the display name of the
  user. If IAM does not give a name within 2 s, the panel shows the PRN (SMA-917, #667).

### Changed

- The AI Gateway overview says "This status applies to all organizations." The page has no
  organization scope (SMA-975, #670).
- The breadcrumb is more compact. A long name in the breadcrumb wraps, so the main area does not
  scroll sideways on a narrow screen (SMA-975, #670, #669).
- The panel of a new API key has its own card surface colour (SMA-975, #670).
- The approval page uses the approval view and the decision form that the agents console shares
  (SMA-799, #669). The page, its texts and its behaviour do not change.
- The console refuses a request that has the header `paigasus-agent-egress`, with 403, on every
  path. A marked request never has a session and cannot sign in (SMA-954, #654).
- The proxy sets `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on every path
  under `/approvals/`, so the token in the path does not leak (SMA-795, #651).

## [0.4.1] - 2026-12-15

### Fixed

- The organization switcher no longer lists an archived organization (SMA-941, #641).

### Changed

- Next.js is now 16.5.0 (#592).

## [0.4.0] - 2026-12-04

### Added

- A new page, "Decision trace", lets a user export the tool decision trace of an organization as a
  file. The gateway checks the permission. The page filters by time range and by API key ID. It
  refuses an API key secret (`pgs_sk_`) in the filter. A new route, `POST /api/decision-trace`,
  sends the request to the gateway. The page needs the gateway capability `gateway.decision.trace` (SMA-802).

## [0.3.0] - 2026-11-20

### Added

- The header shows the Paigasus logo, then the product name. Each console serves a
  `favicon.ico`, also for a visitor who is not signed in (SMA-773).
- The navigation is a collapsible sidebar beside the page. It lists the pages of this console
  only, in groups. A "Navigation" button collapses it at any width. It starts open from 768
  px and collapsed on a narrow screen (SMA-783).
- The brand is a console switcher. A click opens a menu with the other consoles (SMA-783).
- The user menu button and the organization switcher show initials. The full names stay in the
  accessible names (SMA-783).

### Changed

- The dialog footer is one right-aligned row at every width. The focus ring has a contrast of 3.6:1
  in the light theme. The destructive text has a contrast of 6.1:1 in the dark theme (SMA-783).
- The error page for a quota refusal shows "Usage limit reached". Its text tells the user that the
  organization used its token budget for the period (SMA-677).

### Fixed

- The chat playground sends `stream_options.include_usage`. The gateway then charges the usage that
  the upstream reports and not an estimate (SMA-677).

## [0.2.0] - 2026-09-27

### Added

- A readiness route, `GET /gateway/readyz`. It answers 503 `{"status":"unready"}` until the auth
  runtime is built and one OIDC discovery succeeded. After that it answers 200
  `{"status":"ready"}` for the life of the process. It never waits for discovery. The proxy lets
  it through with no session cookie. The Helm chart's readiness probe uses it (SMA-705).
- Two log events. `oidc.discovery_failed` has the stage `readiness` for a discovery that the
  route started. `readiness.runtime_failed` holds only the name of the error that stopped the
  runtime build (SMA-705).

## [0.1.0] - 2026-09-26

### Added

- The first released container image: `ghcr.io/smk1085/paigasus-gateway-console` and
  `docker.io/smaschek/paigasus-gateway-console` (SMA-688).
