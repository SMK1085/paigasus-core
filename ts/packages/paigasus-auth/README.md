# @paigasus/auth

OIDC relying party, Redis-backed session store, and auth route factory for Paigasus console
zones. Design doc:
[`docs/superpowers/specs/2026-09-09-sma-506-auth-design.md`](../../../docs/superpowers/specs/2026-09-09-sma-506-auth-design.md).
Measurements record:
[`docs/superpowers/specs/2026-09-09-sma-506-measurements.md`](../../../docs/superpowers/specs/2026-09-09-sma-506-measurements.md).

## Why this README exists

`@paigasus/auth` composes its environment shape (`authEnvShape`, `src/config.ts`) into
`@paigasus/next-config`'s `defineRuntimeConfig`. That package's `describeIssues` renders a
guidance message only for `custom` zod issues on **its own** keys (`PAIGASUS_ZONE`,
`PAIGASUS_ZONES`). Every validation failure raised by one of this package's variables therefore
surfaces as a bare `<VARIABLE_NAME>: <zod-error-code>`, with no further explanation.

That is deliberate, not a bug to route around: widening the trusted-message allowlist to cover
this package's own `.refine()` messages would let a package-authored string reach the error path
unfiltered — which is exactly the secret-leak vector that filter exists to close. So the remedy
here is documentation, not a mechanism. The table below is the guidance a misconfigured deployment
does not get from the error itself.

## Environment variables

All variables are read once, at first request, through the composed runtime config. A parse
failure at that point is fail-closed: the process serves no request until every required variable
is present and well-formed.

| Variable                                 | Required                                 | Default                                                                         | Expected form                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| ---------------------------------------- | ---------------------------------------- | ------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `PAIGASUS_OIDC_ISSUER`                   | yes                                      | —                                                                               | An absolute `https://` URL, no leading/trailing whitespace, no trailing slash.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `PAIGASUS_OIDC_CLIENT_ID`                | yes                                      | —                                                                               | A non-empty string.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `PAIGASUS_OIDC_CLIENT_SECRET`            | yes                                      | —                                                                               | A non-empty string. Never optional — see "The client secret is required" below.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `PAIGASUS_PUBLIC_ORIGIN`                 | yes                                      | —                                                                               | An absolute `https://` URL, no leading/trailing whitespace, no trailing slash.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `PAIGASUS_OIDC_REDIRECT_URI`             | no                                       | derived from `PAIGASUS_PUBLIC_ORIGIN` + the zone's base path + `/auth/callback` | A well-formed absolute URL (any scheme — an override is typically a reverse-proxy address, not this package's concern).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `PAIGASUS_OIDC_POST_LOGOUT_REDIRECT_URI` | no                                       | derived from `PAIGASUS_PUBLIC_ORIGIN` + the zone's base path + `/`              | A well-formed absolute URL.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `PAIGASUS_OIDC_SCOPES`                   | no                                       | `openid profile email offline_access`, for the authorization request only       | A space-separated scope string. Whitespace is normalized to single spaces: tabs, newlines, form feeds, carriage returns and repeated or surrounding spaces all collapse to one space each (final fix I1). It must contain the scope `openid` after normalization; the parse fails without it, and `openidx` does not count. A value that normalizes to empty (only whitespace) is refused. Keep `offline_access`, except on Keycloak when you want SSO (see "Keycloak: offline or online tokens" below). On other IdPs, removing it can make every access-token expiry log the user out (see "Why `offline_access` is a default scope" below). When the variable is set, each refresh request also sends it as `scope`. When it is absent, a refresh request sends no `scope` (SMA-692). Entra ID needs it: add one scope of the API, for example `api://paigasus-api/access`. |
| `PAIGASUS_OIDC_AUTHORIZATION_AUDIENCE`   | no                                       | — (no `audience` parameter)                                                     | A non-empty string with no leading or trailing whitespace. The authorization request sends it as the `audience` parameter; Auth0 needs it to issue an access token for an API. A refresh request never sends it. Set it to the audience that IAM accepts (`oidc.audience` in the chart) (SMA-692).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `PAIGASUS_OIDC_CLOCK_TOLERANCE_SECONDS`  | no                                       | `30`                                                                            | A positive integer.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `PAIGASUS_OIDC_HTTP_TIMEOUT_MS`          | no                                       | `3500`                                                                          | A positive integer. Must satisfy `2 * PAIGASUS_OIDC_HTTP_TIMEOUT_MS < PAIGASUS_SESSION_LOCK_TTL_MS` — see that variable. OIDC discovery runs before the refresh path takes the session lock, so discovery is not in this 2x budget (SMA-704).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `PAIGASUS_SESSION_STORE`                 | yes                                      | —                                                                               | `redis` or `memory`. There is no third value and no presence-based fallback — a typo fails startup rather than silently downgrading to `memory`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `PAIGASUS_SESSION_REDIS_URL`             | when `PAIGASUS_SESSION_STORE` is `redis` | —                                                                               | A node-redis connection string, e.g. `redis://[[user][:password]@]host[:port][/db-number]`. Required at startup when the store is `redis`; the value is never logged (see "Redaction" below).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `PAIGASUS_SESSION_REDIS_TIMEOUT_MS`      | no                                       | `1000`                                                                          | A positive integer. At most 536870911 ms.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `PAIGASUS_SESSION_TTL_SECONDS`           | no                                       | `28800` (8 hours)                                                               | A positive integer. Idle timeout for a session record.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `PAIGASUS_SESSION_ABSOLUTE_TTL_SECONDS`  | no                                       | `86400` (24 hours)                                                              | A positive integer. Hard ceiling on a session's lifetime regardless of activity.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `PAIGASUS_SESSION_REFRESH_SKEW_SECONDS`  | no                                       | `30`                                                                            | A positive integer. How early, before actual access-token expiry, a refresh is attempted.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `PAIGASUS_SESSION_LOCK_TTL_MS`           | no                                       | `10000`                                                                         | A positive integer. Must stay strictly above `2 * PAIGASUS_OIDC_HTTP_TIMEOUT_MS` — a refresh makes two sequential bounded calls (token exchange, then a JWKS fetch) under this lock, and a refresh that outlives its lock is exactly what the single-flight guarantee (AC 2) depends on not happening. The shipped defaults (`3500`, `10000`) already satisfy this. OIDC discovery is not one of these calls: on a cold process it runs before the lock is taken (SMA-704). The store calls under the lock are not in this rule either; see "Known limits" under "When the identity provider cannot be discovered".                                                                                                                                                                                                                                                            |
| `PAIGASUS_SESSION_LOCK_WAIT_MS`          | no                                       | `3000`                                                                          | A positive integer. How long a concurrent request waits for another request's in-flight refresh before giving up.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |

`createAuthRuntime` also reads two variables this package does **not** own —
`PAIGASUS_ZONE` and `PAIGASUS_ZONES` — from `@paigasus/next-config`'s own shape, to derive
each zone's base path and its redirect URIs. See that package's own README/docs for their form.

### The client secret is required

A BFF (backend-for-frontend) is a confidential OIDC client by definition. Something already
trusted to hold refresh tokens in Redis can hold a client secret; making it optional would only
admit a strictly weaker deployment, for no gain. PKCE is used in addition, always — the client
secret does not replace it.

### Why `offline_access` is a default scope

Without `offline_access`, Entra ID, Auth0 and Okta never issue a refresh token for the code flow.
This package deletes the session and logs the user out the moment the access token expires if no
refresh token is available — which, on some providers, is as often as every five minutes. Keep
`offline_access` in `PAIGASUS_OIDC_SCOPES` unless you have verified your IdP issues refresh tokens
without it, or you use Keycloak and want SSO (see the next section).

**`createAuthRuntime` does not check this at startup, and there is no first-login assertion.**
`handleCallback` (`src/http/routes.ts`) writes the session record with `refreshToken` simply
absent when the token response carries none — nothing fails loudly at that point. The actual
failure surfaces later and silently: `resolveSession` (`src/core/single-flight.ts`) deletes the
record the first time it needs to refresh and finds no `refreshToken`, logging
`session.deleted` with `reason: 'no_refresh_token'` and signing the user out. Dropping
`offline_access` against an IdP that then issues no refresh token therefore produces **mass
logouts at first access-token expiry**, not a startup error — every active session on that
deployment signs out together, at whatever interval the IdP's access-token lifetime is.

#### Keycloak: offline or online tokens

Keycloak issues a refresh token for the code flow also without `offline_access`. That token is an
online token (`typ: Refresh`). With `offline_access`, Keycloak issues an offline token
(`typ: Offline`), and it keeps no SSO session after the console login (SMA-682). Then other
applications of the realm get no SSO from a console login, and a new authorization request shows
the login form again. An SSO session that another application of the realm started first stays
(SMA-682 spec § 13, row M10).

To keep the SSO session, do the two steps. Set `PAIGASUS_OIDC_SCOPES` to `openid profile email`.
Put `offline_access` in the client's optional client scopes, not in its default client scopes.
Keycloak grants a default client scope also when the console does not request it.

With online tokens, each refresh needs a live Keycloak SSO session. So the console session ends
when the SSO session ends. On the Keycloak defaults (`SSO Session Idle` 30 min, `SSO Session Max`
10 h), this is shorter than the session defaults of this package (8 h idle, 24 h absolute). Read
the trade-off and the three setups in
[RUNBOOK-chart § 6, "Keycloak: online tokens and session length"](../../../docs/ops/RUNBOOK-chart.md#6-the-idp-contract)
before you change the scopes.

### The session store: `redis` vs `memory`

`PAIGASUS_SESSION_STORE=memory` is for **local development and single-process tests only.** It
does not satisfy AC 2 (exactly one refresh, system-wide) across processes, and a real deployment
is not single-process:

- Each zone in a multi-zone deployment (`PAIGASUS_ZONES` naming more than one zone) is a
  **separate Next process.** Under `memory`, a user who signs in on zone A is anonymous on zone B
  — the zones share nothing, because there is nothing outside the one process holding the state.
- The single-flight refresh lock (design doc § 8) is also per-process under `memory`, so two
  processes can each start their own refresh for the same session at the same time. AC 2's
  "exactly one refresh" guarantee holds only within a single process.

Because a silently-downgraded production deployment is worse than a loud failure,
**`createAuthRuntime` refuses to start with `PAIGASUS_SESSION_STORE=memory` when `PAIGASUS_ZONES`
declares more than one zone.** Use `redis` for anything beyond a single-process
development or test deployment.

### When Redis stops answering (SMA-651)

T below is `PAIGASUS_SESSION_REDIS_TIMEOUT_MS` (default 1000 ms, at most 536870911 ms, no minimum).

- **Every store operation except `close()` has a deadline of 4T.** node-redis's own command
  timeout covers only a command that waits in its queue. A Redis that accepts a command and never
  replies is bounded by this deadline alone. `close()` has no deadline: it destroys the connection
  at once.
- **The first expiry opens a circuit for 4T.** While it is open, every store call fails at once and
  the store writes nothing to Redis. That silence lets the client's idle timer (2T) tear down the
  wedged connection and reconnect. The circuit closes when the client reconnects, or when the 4T
  cooldown ends.
- **One `store.operation_timeout` event** (`{ operation, deadlineMs }`) is logged each time the
  circuit opens. `getSession()` still logs `store.unavailable` for each failed read.
- **The first connect waits at most T.** If Redis is unreachable at start-up, the store is still
  created, every call fails at once until Redis answers, and the store then works with no restart.
- **The client sends one PING every T** to keep a healthy idle connection open. A console process
  has one such client per zone for sessions, plus one for the descriptor cache.

**A failed store call on a page can sign the user out.** `requireSession()` treats a store failure
as "no session" and redirects to `/auth/login`. When `/auth/login` then runs against a store that
answers, it deletes the presented session and clears the cookie. So a Redis stall longer than 4T (a
fork stall during BGSAVE, an fsync stall, a failover) can send a user who loads a page in that
window to the login page, and a new sign-in then replaces the old session. Raise T if your Redis can
stall longer than that. Size T against the worst event-loop lag of the Node process too: a stall
longer than 4T in the process itself fires the deadlines before the replies are read.

**The auth routes answer a store failure with a 503 (SMA-653).** When a store call on
`/auth/login`, `/auth/callback` or `/auth/logout` fails, the route returns a 503 with
`Retry-After: 5`, `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, a strict CSP and no
`Set-Cookie`, and a small HTML page with a retry control:

- `/auth/login`: a link. If the browser holds a session cookie, the link goes to `returnTo`, so a
  session that survived the stall is not deleted by the retry. Otherwise it goes to
  `/auth/login?returnTo=…`. If `returnTo` is a public page, the link opens that page directly, and
  the user must choose sign-in again.
- `/auth/callback`: a link to `/auth/login`. If the code exchange already succeeded, the link
  carries `?returnTo=…`, and the route first revokes the new refresh token, best effort.
- `/auth/logout`: if only the read fails, the delete still runs and logout completes. If the delete
  fails, the route revokes the refresh token it read (best effort), keeps the session cookie, and
  shows a form that posts to `/auth/logout` again. The user sees that logout did not finish.

Each failed store call logs `store.unavailable` with a `stage` of `login_put_transaction`,
`login_delete`, `callback_take_transaction`, `callback_delete`, `callback_set`, `logout_get` or
`logout_delete` (pages use `get_session`, the refresh lock uses `release_lock`). Do not put an
ingress custom error page or a mesh retry policy for 503 in front of the auth routes: the first
removes the retry control, and the second replays logins and logouts. This applies to the
discovery 503 too (see "When the identity provider cannot be discovered" below).

**Redis ACL.** The store's Redis user needs `+get`, `+set`, `+del`, `+eval` and `+ping`.
`+client|setinfo` is optional (node-redis sends CLIENT SETINFO at connect and ignores the error).
Without `+ping`, every PING gets `-NOPERM`; the connection stays open, and nothing reports the
missing permission.

### Redaction

No event this package logs carries a token, a refresh token, an authorization code, the client
secret, the Redis connection string, or a transaction secret. A logged session id (`sid`) is
truncated to 8 characters — enough to correlate a support request, not enough to replay. This
holds even for an unhandled adapter error: this package never logs a caught node-redis or
`openid-client` error object directly (both can embed a URL or a DSN in their own error text) —
only a fixed name and message are extracted for logging.

A malformed, empty or whitespace-only `PAIGASUS_SESSION_REDIS_URL` fails with an `AuthConfigError`
with the fixed message `PAIGASUS_SESSION_REDIS_URL is not a valid Redis URL` (SMA-715). The
node-redis parse error is dropped: its `input` property holds the whole URL, password included. The
message gives no detail, so check the value for these usual causes:

- an empty or whitespace-only value, for example an empty `session-redis-url` Secret key (without
  this check, node-redis would connect to `localhost:6379`);
- a password that holds `@`, `:`, `/`, `?`, `#` or `%` and is not percent-encoded;
- a port above 65535;
- a scheme other than `redis:`, `rediss:` or `unix:`;
- a database path or a `db` parameter that is not a number.

`session.refresh_failed` can carry `oauthError` (SMA-692). It is the OAuth error code of a
transient refresh failure: one code of the RFC 6749 § 5.2 list, or `other` for any other value.
It shows, for example, an `invalid_scope` after a scope change. A failure with no OAuth code, such
as a network error, has no `oauthError`.

`session.refresh_failed` can also carry `stage: 'discovery'` (SMA-704). This value means OIDC
discovery failed before the session lock was taken. No token request was sent.

## Routes

`createAuthRoutes` / `createAuthRoutes(...).handle` (see `@paigasus/auth/server`) serve four
routes under a zone's base path:

| Route                             | Purpose                                                                                                  |
| --------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `<basePath>/auth/login`           | Starts the authorization-code + PKCE flow, redirects to the IdP.                                         |
| `<basePath>/auth/callback`        | The IdP's redirect target. Exchanges the code, creates the session.                                      |
| `<basePath>/auth/logout`          | Deletes the session record first, then redirects to the IdP's end-session endpoint (see "Logout" below). |
| `<basePath>/auth/logout/callback` | The IdP's post-logout redirect target.                                                                   |

Under Next, a zone mounts these routes at `app/auth/[...auth]/route.ts` and exports
`createAuthRouteHandler(runtime)` as `GET` and `POST`. Next removes the basePath from a route
handler's `req.url` and puts the server's bind address in it. So `createAuthRouteHandler` rebuilds
the URL as `PAIGASUS_PUBLIC_ORIGIN` + basePath + path + query before it dispatches. A plain server
that passes the full path (this package's e2e fixture) works too. The callback sends `redirect_uri`
from `runtime.redirectUri`, never from the request URL, so it always equals the value sent to the
IdP's `/authorize`. `/auth/login` resolves the dot segments of a `returnTo` path first. It then
replaces a path under the zone's own `/auth/` routes with the zone root, so a crafted link cannot
loop.

### When the identity provider cannot be discovered (SMA-656)

The OIDC client gets the IdP's discovery document on the first call that needs it, and keeps it
for the life of the process. In a console behind the chart, the first caller is the readiness
route (`/readyz`, SMA-705, below). A login, a callback, a refresh, a revocation or a logout can be
the first caller instead. This happens only when nothing probes `/readyz`, for example a local
`next start`. A failed
discovery is not kept: the next call tries again, and it can wait up to
`PAIGASUS_OIDC_HTTP_TIMEOUT_MS`.

**`/auth/login` and `/auth/callback` answer a discovery failure with a 503.** The headers are the
same as the store 503 above: `Retry-After: 5`, `Cache-Control: no-store`,
`Referrer-Policy: no-referrer`, the strict CSP, and no `Set-Cookie`. The page says "The identity
provider is not available. Try again in a few seconds." The retry link:

- `/auth/login`: with a session cookie, the link goes to `returnTo`. Without one, it goes to
  `/auth/login?returnTo=…`. The route makes no store call, so the session record and its cookie
  stay as they were.
- `/auth/callback`: the route has already consumed the login transaction, so the link starts a new
  login. With a session cookie, the link goes to the transaction's `returnTo`, so a session that a
  second tab created is not deleted. Without one, it goes to `/auth/login?returnTo=…`. The
  authorization code is not spent and no tokens exist, so nothing is revoked. Before SMA-656 this
  case gave the `login failed` 502.

A reload of the callback 503 page sends the callback URL again. The transaction is gone, so that
request logs `login.callback_rejected` with `reason: 'state_unknown'` and redirects to
`/auth/login` with NO `returnTo`. The original destination does not survive the reload. This is not
a replay attack.

**The `oidc.discovery_failed` event.** Each such 503 logs one event, `{ zone, stage, reason }`.
`stage` is `login`, `callback` or `readiness`. The readiness route logs `readiness` for an attempt
that it started (SMA-705). The event never holds the caught error, its message, its name or a URL.
It means "this process has no discovered configuration, and a login, a callback or the readiness
route needed one". A login or a callback can join an attempt that the readiness route started. A
refresh can join it too, but it logs `session.refresh_failed` with `stage: 'discovery'`, not
`oidc.discovery_failed`. Then one failure logs one event for each joiner. Its absence does NOT
mean that the IdP is healthy.
`reason` is one of:

| `reason`            | What failed                                                                        | Probably                                                    |
| ------------------- | ---------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| `timeout`           | no answer within `PAIGASUS_OIDC_HTTP_TIMEOUT_MS`, or the body timed out            | an outage                                                   |
| `network`           | the connection failed (refused, reset, `EAI_AGAIN`, …)                             | an outage, but an egress block gives the same value         |
| `dns`               | the host name does not exist (`ENOTFOUND`)                                         | a defect                                                    |
| `tls`               | the certificate was refused                                                        | a defect (this package has no CA-bundle setting)            |
| `http_server_error` | the document answered with a 5xx status                                            | an outage, but a misconfigured ingress gives the same value |
| `http_client_error` | the document answered with another status, for example 404 for a wrong realm       | a defect                                                    |
| `invalid_metadata`  | the body is not JSON, is not valid metadata, or its `issuer` is not a URL          | a defect                                                    |
| `issuer_mismatch`   | the document's `issuer` is not `PAIGASUS_OIDC_ISSUER` (a trailing slash is enough) | a defect                                                    |
| `other`             | anything else                                                                      | unknown                                                     |

So the 503 is NOT a promise that the fault is temporary. A configuration defect gives the same page,
and its retry link cannot work until the configuration is correct. Read `reason` first.

**Known limits.**

- An IdP outage that starts AFTER the first successful discovery does not give this 503.
  `/auth/login` then redirects to an IdP that does not answer.
- A pod that cannot discover is not ready, so the Service sends it no login or callback traffic
  (SMA-705, "The readiness route" below). Before SMA-705 such a pod stayed ready. Behind a
  round-robin balancer it then failed the callbacks of logins that other pods started.
- The refresh path does not use this 503; a discovery failure there stays a transient failure.
  Discovery runs before the refresh path takes its per-session lock (SMA-704). So the lock's
  budget, `2 * PAIGASUS_OIDC_HTTP_TIMEOUT_MS`, holds only the token call and the JWKS call. On a
  cold process, a request that must refresh first waits up to `PAIGASUS_OIDC_HTTP_TIMEOUT_MS` for
  discovery, outside the lock.
- The store calls under the refresh lock are not in that budget. Each one can take up to 4 ×
  `PAIGASUS_SESSION_REDIS_TIMEOUT_MS` (4000 ms at the default). One slow store read plus two slow
  IdP calls (11000 ms at the defaults) can outlast the 10000 ms lock TTL. No issue tracks this.

### The readiness route (SMA-705)

`@paigasus/auth/server` exports `readinessResponse(getRuntime, logger)`. Each console mounts it as
`app/readyz/route.ts`, so the route is `<basePath>/readyz`. The route is public: each app's
`proxy.ts` lists `/readyz` in `publicPaths`. The Helm chart's readiness probe calls it. `/healthz`
does not change: it parses the configuration and touches no dependency.

| State                        | Answer                                                                          |
| ---------------------------- | ------------------------------------------------------------------------------- |
| The runtime build failed     | 503 `{"status":"unready"}`, and one `readiness.runtime_failed` event            |
| Discovery has not started    | 503 `{"status":"unready"}`. The route starts discovery and does not wait for it |
| Discovery is in flight       | 503 `{"status":"unready"}`                                                      |
| Discovery succeeded one time | 200 `{"status":"ready"}`                                                        |

Every answer has `Cache-Control: no-store`. The body never says why the pod is not ready, because
the route is public. Read the log.

- **Ready is sticky.** After one successful discovery, the pod stays ready for the life of the
  process. The adapter never discovers again. An IdP outage after that affects every pod.
  Removing every pod would also remove the pages of signed-in users.
- **The route never waits for discovery.** The next probe sees the result. The first call of a
  process builds the runtime, and that includes the Redis connect (bounded by
  `PAIGASUS_SESSION_REDIS_TIMEOUT_MS`). So the first probe can pass the kubelet's default 1 s
  timeout. The kubelet then counts one failure, and the next probe finds the runtime.
- **Readiness does not check Redis.** Every console pod shares one Redis, so a Redis fault would
  take every pod out of rotation. The store 503 above answers a store fault.
- **`readiness.runtime_failed { error, code }`.** The runtime build failed: a configuration parse
  error, a cross-field rule, or the Redis client build. `error` is the error's `name` only, for
  example `TypeError`. `code` is present only when the error is one of this package's own errors
  (an `AuthError`). A cross-field rule and a malformed, empty or whitespace-only
  `PAIGASUS_SESSION_REDIS_URL` both log `error: 'AuthConfigError', code: 'auth_config_invalid'`
  (SMA-715; see "Redaction"). The event never holds the error message, its other properties, or
  the `code` of an error from another library. Each probe tries the build again.

**Known limits.**

- A fresh install or a full restart during an IdP outage leaves no ready console pod. The ingress
  then answers 503 for every console page, also for a signed-in user. A rolling update keeps the
  old ready pods.
- A configuration defect (a wrong issuer, a wrong CA, a malformed Redis URL) keeps the pod not
  ready for ever. The log shows the `reason`, or the error name and, for a configuration refusal,
  the `code` `auth_config_invalid`.
- A failing pod logs about one `oidc.discovery_failed` line each 10 s: each probe after a settled
  failure starts a new attempt. A login, a callback or a refresh that joins the attempt adds its
  own event.
- Ready proves discovery only. It does not prove that the pod reaches `token_endpoint` or
  `jwks_uri`. A pod-local fault after the first success (DNS or egress on one node) does not make
  the pod not ready.
- The route is not rate-limited. The adapter joins an attempt in flight, so the IdP gets at most
  one discovery request at a time per pod. A caller that loops `/readyz` against a fast failure
  gets back-to-back IdP requests and one log line per attempt.
- Nothing makes a third console app ship `app/readyz/route.ts`.

## Cookies

Every cookie this package writes carries the `__Host-` prefix: `__Host-pgs_sid` (the session
cookie, a browser-session cookie with no `Max-Age`) and one `__Host-pgs_txn_<id>` per in-flight
login attempt. `__Host-` forces `Secure`, `Path=/`, and no `Domain` attribute — there is no
configuration knob for the cookie names, and none is planned: all zones share one cookie on one
origin, and a knob would invite exactly one drift.

`__Host-pgs_rt` carries the return target from the proxy to `/auth/login` (SMA-974 sweep). It is for
pages that hold a bearer token in their path (an invite link, an approval link). The proxy writes it
when it sends a visitor to the login route from a page that is listed in `returnToCookiePaths`. It lives
30 seconds. `/auth/login` reads it, stores the target in the login transaction and clears it. Every
other page keeps the `?returnTo=` query, because the cookie is ONE slot per browser, shared by every
tab and every zone on the origin. `/auth/login` uses a cookie target only when it is under this zone's
own basePath. It ignores and clears a target of another zone. It applies the same `returnTo` rules as
for the query (same-origin, the auth-route loop guard). The `returnTo` query still works and wins over
the cookie. A target longer than 1024 encoded characters stays in the query.

For a page that holds a token in its path, list its prefix in `createAuthMiddleware`'s
`returnToCookiePaths` and call `requireSession(runtime, { returnTo, returnToInCookie: true })`. A stale
session cookie passes the proxy, and a server component cannot write a cookie. So the proxy writes the
cookie on a `GET` to a listed path. It never writes it on a `POST`: a cookie on a Server Action response
makes Next re-render the page, and the action loses its result.

Known limits of the cookie flow: two token pages that start a login in the same 30 seconds share the one
slot, so one of them lands on the zone root. A "Try again" link on a 503 page of `/auth/login` has no
target when the target came from the cookie, so a retry after 30 seconds uses the zone root. A signed-in
`GET` of a token page leaves the cookie for 30 seconds, and a bare sign-in in that time uses it. The
`/auth/callback` 503 "Try again" links, and the gateway "Sign in again" link, still carry the target in
a `returnTo` query.

## Logout revokes, not just clears (AC 3)

`/auth/logout` deletes the session record from the store **before** redirecting to the IdP —
delete-first, not delete-after. A copy of the session cookie captured before logout is therefore
dead immediately: the store lookup that `getSession`/`requireSession` performs on every request
fails, regardless of whether the browser that presents the stolen cookie ever reaches the IdP's
own end-session endpoint.

### Logout sends `id_token_hint`

The session record stores the raw ID token (`idToken`, SMA-681). Logout sends it to the IdP's
end-session endpoint as `id_token_hint`. OpenID Connect RP-Initiated Logout 1.0 requires the IdP
to ask "Do you want to log out?" when the hint is missing. Keycloak 26.4 asks when an SSO session is
live. Logout sends the token also after its `exp`. Keycloak 26.4 accepted a hint 15 s past its
`exp` (SMA-681 spec § 3, row M-d).

Logout sends the hint only when the token's `aud` contains the runtime's own client id. All zones
share one session cookie and one store. Keycloak rejects a hint whose `aud` is another client
(SMA-681 spec § 3, row M-g). With no session cookie, no record, a failed store read, or another
`aud`, logout sends no hint. It still redirects to the IdP.

The hint puts the ID token into the redirect URL, so the browser history and the IdP's access log
hold it. The record changed to `version: 2` for this, so the deploy logs out every active user.

## Middleware does no authorization (AC 4)

`createAuthMiddleware` (`@paigasus/auth/middleware`) is its own package entry point, structurally
unable to import a session store, a principal resolver, or `openid-client`. It checks only whether
the session cookie is **present** — never whether it is valid. A forged or expired cookie passes
the middleware and is rejected downstream, by the real store lookup inside
`getSession()`/`requireSession()`. This split is what keeps a future edit from turning the
middleware into an authorizer (the CVE-2025-29927 middleware-auth-bypass shape); see
`src/middleware.ts`'s own header and `tests/middleware.test.ts`'s import-graph assertion.

### `publicPaths` must list every route this package serves

The middleware compares `req.nextUrl.pathname`, which Next gives WITHOUT the zone's basePath. So
`publicPaths` and `loginPath` are basePath-relative: `/auth/login`, not `/iam/auth/login`. The
middleware puts the basePath back when it builds the login redirect and its `returnTo` value.

`createAuthMiddleware({ publicPaths, loginPath })` requires `publicPaths` to name every route
`createAuthRoutes` dispatches on: the login, callback, logout, and logout-callback paths. **Do not
hand-copy this list.** Build it with `authRoutePaths()` (`@paigasus/auth/middleware`), which
returns the four basePath-relative paths from the shared route table:

```ts
// proxy.ts
import { authRoutePaths, createAuthMiddleware } from '@paigasus/auth/middleware';

export default createAuthMiddleware({ publicPaths: [...authRoutePaths(), '/'], loginPath: '/auth/login' });
```

`requireSession()` redirects to the basePath-relative `/auth/login` for the same reason: Next's
`redirect()` adds the basePath itself.

If a path is missing — the callback path is the easy one to miss — the failure has no error
anywhere: `/auth/login` clears the session cookie, the identity provider's redirect back to
`/auth/callback` arrives with no cookie, middleware sees a non-public path with no cookie and
bounces it back to `/auth/login`, which clears the cookie again and redirects again. The visitor
loops forever between the two paths. This is the default outcome of copying a middleware example
without reading this section, which is why `authRoutePaths` exists instead of a documentation
comment alone.

## `/client` never sees a token (AC 5)

`@paigasus/auth/client` imports nothing beyond `react` and the `SessionView` type. A client
bundle built from that entry point cannot embed a store, an OIDC client, or a secret — there is no
import path from it to anything that holds one.

## `can()` fails open while grants are deferred (§ 13 of the design doc)

`can()` (`@paigasus/auth/client`) is a **cosmetic** navigation-visibility check, never the
authorization decision — every mutating action is re-checked authoritatively by IAM, server-side,
regardless of what `can()` returns. Until `SMA-508` wires a real grants resolver,
`SessionView.grantsAvailable` is `false` and `can()` returns `true` for every check. This is
deliberate: failing closed here would render a console with no navigation at all, before a
downstream consumer (`@paigasus/app-shell`) ever gets the chance to let IAM answer.

## Not covered by this package

- Metrics/observability beyond structured log events — there is no TypeScript observability crate
  yet (design doc § 12).
- A real grants/memberships snapshot — the session carries an empty, typed slot for it; wiring a
  live resolver is `SMA-508`.
- Mounting these routes and this middleware inside a zone app — this package is tested as a
  library, not inside a real Next application (see `tests/e2e/` for the closest approximation, a
  standalone fixture server).
