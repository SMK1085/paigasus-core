# `@paigasus/iam-console`

The IAM zone of the Paigasus console (ADR-0017). It is a Next.js 16 app, mounted at `/iam`, that
runs as a standalone server. It has the login, the console shell, the tenancy screens, the 403
view and the capability-gated audit screen. Design: `docs/superpowers/specs/2026-09-11-sma-511-iam-console-design.md`.

## Screens

One line for each page under `app/(console)`. Each path starts at the ingress.

- `/iam/orgs`: your organizations, and the list of all organizations.
- `/iam/orgs/[org]`: the overview of an organization.
- `/iam/orgs/[org]/general`: the name and the lifecycle of an organization.
- `/iam/orgs/[org]/members`: the members and the invites of an organization.
- `/iam/orgs/[org]/teams`: the teams of an organization.
- `/iam/orgs/[org]/teams/[team]`: the overview of a team.
- `/iam/orgs/[org]/teams/[team]/general`: the name and the lifecycle of a team.
- `/iam/orgs/[org]/teams/[team]/members`: the members of a team.
- `/iam/orgs/[org]/teams/[team]/projects`: the projects of a team.
- `/iam/orgs/[org]/teams/[team]/tools`: the tool grants of a team.
- `/iam/orgs/[org]/teams/[team]/projects/[project]`: the overview of a project.
- `/iam/orgs/[org]/teams/[team]/projects/[project]/general`: the name and the lifecycle of a project.
- `/iam/orgs/[org]/teams/[team]/projects/[project]/members`: the members of a project.
- `/iam/orgs/[org]/teams/[team]/projects/[project]/tools`: the tool grants of a project.
- `/iam/users`: the user directory. Root only.
- `/iam/users/[user]`: Root only. Read-only. The search of the Users page finds the person. A role at one
  agent shows as `Agent <id>` below its organization.
- `/iam/roles`: Root only. Needs `iam.authz.cedar`. The action list comes from the policy text of IAM.
- `/iam/roles/[role]`: Root only. Needs `iam.authz.cedar`. The action list comes from the policy text of IAM. For a role
  that can be granted at one agent (`agent_user`), the page says that the agents console shows and changes that grant.
- `/iam/policies`: Root only. Read-only. Needs `iam.authz.cedar`. The custom policies and the system policies.
- `/iam/policies/detail?id=…`: Root only. Read-only. Needs `iam.authz.cedar`. One policy and its text. The id is in
  the query, because IAM puts no limit on its characters. The page shows a character that hides text as its code.
- `/iam/audit`: the audit log. Root only. Needs `iam.audit`.
- `/iam/dead-letters`: the parked outbox events. Root only. Needs `iam.deadletters`.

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
memory store once `PAIGASUS_ZONES` names more than one zone, and the dev stack always runs all
three. Accept the self-signed certificate once for each of the two origins it uses: the
terminator on port 8443, and the fake OIDC provider on port 8444, where login redirects — both
ports are fixed, so each exception persists across runs. Hot reload works: the terminator tunnels
the WebSocket. A restart logs you out, because Redis is new each run. On shutdown the command
restores `next-env.d.ts` and removes the `AGENTS.md`/`CLAUDE.md` files Next generates, so it leaves
the working tree as it found it.

## Rules that the code depends on

- Every file in `lib/` starts with `import 'server-only'`. A client component that imports one fails the build.
- Relative imports in `app/`, `lib/` and `proxy.ts` have no file extension (Turbopack, see `CLAUDE.md`).
- No page and no Server Action skips its IAM call because `mayI()` said no. `mayI()` (`@paigasus/console-core`'s `authorize.ts`) only hides a button, a form, a section or a nav entry. IAM decides.
- Every Server Action gets its client through `iamClients()`, so `requireSession()` runs for each action. `tests/unit/actions-structure.test.ts` holds this rule, and a new action must be added to its list.
- URLs use UUIDs. A segment that is not a UUID is a 404 with no IAM call. A team or project whose IAM answer disagrees with the URL is a 404.
- There is no `loading.tsx` under `app/(console)/`, and none may be added: its Suspense boundary lets Next send status 200 before a page's `forbidden()` throws, so the 403 status is lost (e2e R4 asserts it).
- No `NEXT_PUBLIC_` anywhere (`repo:next-public-free`). Every deployment value is read at request time.
- Each node page calls the access loader of its level. It gives `NodeTabs` to `ConsolePage`. There is no nested layout for the tabs.
- Counts load on the Overview tab only.
- A table is in a `SectionCard`. Its actions are in the card header. It is a `DataTable` of `@paigasus/ui/data-table`, with its columns in a `'use client'` definition file. The page or its loader builds the rows field by field, because each field goes to the browser. The table shows its own pager, so the card has no footer for it.

## UI patterns

The console uses the shared parts of `@paigasus/ui` (SMA-1112).

- Buttons are `Button` or `SubmitButton`.
- A destructive action asks in a `ConfirmDialog`. A list has one dialog above its rows. The dialog stays open until the answer arrives.
- A success shows as a toast when the form, the dialog or the row goes away. An error shows inline. A toast has no secret.
- A date uses `<DateTime>`, `formatDate` or `formatDateTime`. The parked-time filters keep ISO text.
- Each page has a static `metadata` title. `tests/unit/titles.test.ts` fails for a new page with no title.

## Environment

The image reads these variables at the first request. A parse failure stops every request.

| Group     | Variables                                                                                                                                    |
| --------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| Zone      | `PAIGASUS_ZONE=iam`, `PAIGASUS_ZONES` (JSON, the same in every zone)                                                                         |
| Auth      | the `authEnvShape` keys (`ts/packages/paigasus-auth/README.md`). Use `PAIGASUS_SESSION_STORE=redis` in a deployment with more than one zone. |
| Discovery | `PAIGASUS_SERVICES` (JSON; it must contain `iam`, IAM's HTTP address), optional `PAIGASUS_DISCOVERY_*_MS`                                    |
| IAM       | `PAIGASUS_IAM_GRPC_URL` (IAM's gRPC address: absolute `http:` or `https:`, no credentials, no query, no fragment)                            |
| IAM CA    | optional `PAIGASUS_IAM_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of IAM's gRPC certificate. Read the section below.          |

### `PAIGASUS_IAM_GRPC_CA_PATH`

Set it when IAM serves gRPC over TLS with a certificate of a private CA. The value is an absolute path to a PEM file with one or more certificates. The console gives TLS the certificates only, not the comments of the file.

- The CA **replaces** the default trust for the IAM connection. It applies to no other connection.
- With no variable, the console trusts the default roots of Node.js and `NODE_EXTRA_CA_CERTS`.
- Use it only with an `https:` value of `PAIGASUS_IAM_GRPC_URL`. With an `http:` value, the config parse succeeds, but each IAM call fails.
- The empty value is not permitted. To trust the default roots, do not set the variable.
- The console reads the file at the config parse and keeps the certificates. Restart the console after a change of the CA.

When the parse fails, the console is not ready, and the readiness probe logs only `readiness.runtime_failed`. Call `/iam/healthz` one time: it answers 500, and the log then names the variable, but not the cause. The possible causes are:

- The value is empty or is not an absolute path.
- The file does not exist or cannot be read.
- The file holds no certificate, or it holds a certificate that cannot be read or is cut.
- The file holds a PEM block with a label other than `CERTIFICATE`, for example `TRUSTED CERTIFICATE`.
- The file holds the text `PRIVATE KEY`, also in a comment.

`.env.local.example` still carries the pre-rename variable set. This branch could not update it: a
session permission rule denied access to `.env.*` paths. The table below, plus spec § 10, are the
contract until someone syncs that file.

Deployment assumptions (spec § 10):

- IAM's `authn.issuers[].audiences` accepts the audience of the console client's access tokens.
- The ingress forwards `Host` (or `X-Forwarded-Host`) unchanged. Otherwise Next's Server Action origin check fails.
- The console reaches IAM's gRPC port over h2c in the cluster, or over TLS with a CA that Node trusts (`NODE_EXTRA_CA_CERTS`) or that `PAIGASUS_IAM_GRPC_CA_PATH` names.
- The OIDC client registers `https://<origin>/iam/auth/callback` as a redirect URI and `https://<origin>/iam/` as the post-logout URI.

## Commands

| Task                                                                         | Command                             |
| ---------------------------------------------------------------------------- | ----------------------------------- |
| Build (asserts the standalone `server.js`)                                   | `moon run iam-console-ts:build`     |
| Unit, integration, standalone smoke, client-boundary fixture, Tailwind guard | `moon run iam-console-ts:test`      |
| Browser tier                                                                 | `moon run iam-console-ts:test-e2e`  |
| Type check                                                                   | `moon run iam-console-ts:typecheck` |

No tier needs Docker or a live service.

## Test tiers

- **Unit and integration** (`tests/unit`, `tests/integration`, vitest). The integration tests talk real gRPC to an in-process fake IAM (`@paigasus/console-core`'s `testing/fake-iam.ts`), and MSW serves `GET /v1/service-info`. Loaders (`load.ts`) take their IAM client and `mayI` as arguments, and commands (`commands.ts`) take their IAM client only, so the tests call them with no session and no Next runtime.
- **Client boundary** (`tests/build-guard/client-boundary.test.ts`). `next build` on `tests/fixtures/client-imports-sdk` must fail with the `server-only` error; the same code in a server component (`tests/fixtures/server-imports-sdk`) must build.
- **Browser** (`tests/e2e`, Playwright). A production build runs through the standalone server behind an in-process TLS terminator, with the fake IAM and a fake HTTPS IdP. The session store is `memory`, so the zone map holds one zone. Each row of the spec's § 9.4 table is one test (`R1`–`R34`); `tests/unit/e2e-rows.test.ts` holds that.

## Known limits

- The attach form takes a raw principal PRN: IAM has no user lookup RPC.
- `mayI()` fails open: when `IsAuthorized` fails, a button shows, and IAM then denies the action.
- Only the screen protects a held `agent_host` role. For a caller who is not a platform admin, **Edit
  roles** locks it in the dialog, and **Remove** does not show for its holder. The two commands do not check it, and IAM lets an org admin
  revoke it. So after a failed permission read, an org admin can revoke `agent_host`, and cannot grant
  it again.
- The e2e tier runs one zone. A two-zone test belongs to SMA-513.
- `Introspect` reports no role grants (SMA-633), so the app asks `IsAuthorized` about itself instead of reading grants from the session (a recorded departure from ADR-0017 decision 8).
- `forbidden()` needs the experimental `authInterrupts` flag. E2e row R4 asserts the real HTTP 403, so a Next upgrade that changes the flag reds CI. The fallback, an inline view with status 200, is recorded in spec § 6.2 and not built.
- The 403 view shows the correlation id only when `FORBIDDEN_VIEW_CORRELATION` (`@paigasus/console-core`'s `src/correlation.ts`) is `'header'`. When it is `'fallback'`, `callIam` logs the id with the path, and the section and form 403s show it.
- The console layout calls `myScopes()` on every console page for the organization switcher. That is one `WhoAmI` (SMA-632), up to ten `ListRoleGrants` pages and up to 50 tenancy reads per render. The cost is not measured (spec § 12). If it is too slow, a short-lived per-session cache is the next step.
- `@paigasus/console-core`'s `src/prn-tenancy.ts` is NO LONGER an ADR-0005 exception (SMA-634). The PRN grammar lives once, in `paigasus-kernel`, and this module calls it through `@paigasus/kernel`; what stays here is IAM's tenancy rule, a UUID guard for a URL segment and a length limit for the FFI boundary. `tests/unit/prn-tenancy.test.ts` replays every vector of the kernel parity corpus, and `tests/unit/prn-tenancy-delegation.test.ts` mocks the kernel and fails if the file reads a PRN itself. Both files moved out of this app's `lib/` into the shared package (SMA-512 PR 2).
- This app loads `@paigasus/kernel` through its WASM binding, on the server too (SMA-634, ADR-0022). The napi binding cannot load in a Next build: pnpm installs a `file:` target once, at install time, by the package's `files` allowlist, and Turbopack refuses a `link:` symlink whose target is outside its root. So the kernel's `.` export is the wasm entry under every condition, and `@paigasus/kernel/napi` stays reachable for the kernel's own tests alone. `rs/crates/bindings/paigasus-wasm/paigasus_wasm_bg.wasm` and its four glue files are COMMITTED, written only by `moon run paigasus-kernel-ts:generate-wasm`, and held to the Rust source by a four-check drift gate. A wasm that cannot load 500s EVERY `(console)` page, not only the PRN pages.
