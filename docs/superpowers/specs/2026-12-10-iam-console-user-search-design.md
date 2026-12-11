# IAM console: user search and the user picker — design

Date: 2026-12-10. Status: approved 2026-12-10. Linear issue: SMA-928.

## 1. Intent

The IAM console has no way to find a user. IAM has no RPC that lists or searches users.
`FindUserByEmail` finds one user by an exact email, and only Root can call it
(`rs/crates/services/paigasus-iam/src/application/user_identities.rs:114`, action `GetUser` at Root).
The SMA-511 spec (§ 2.4, § 5.2) records this limit. Because of it, the "Add member" form
(`ts/apps/iam-console/app/_components/membership-form.tsx`) asks for a raw principal PRN.

This work gives:

1. Root a user directory with a search over all users.
2. An org admin a way to find a user for the "Add member" form, without a view of the users of
   other tenants.

This is item 1 and item 2 of the IAM console improvement list (2026-12-10 conversation). Items 3 to 7
(user detail page, service accounts and API keys, audit filters, "My access", role grants view) are
separate designs.

## 2. Goals, non-goals, anti-goals

Goals:
- Root can search all users by a part of the email or the display name, without case.
- An admin of a node can search the users who are members of that node or of a node below it.
- An admin who may attach members to a node can find any user by the exact email.
- The "Add member" form uses a picker, not a PRN text field, for users.
- One audit record for each `LookupUserForMembership` call, for a hit and for a miss (see § 5.3).

Non-goals:
- A user detail page, user edit, or user status change (item 3).
- Search over service accounts. The picker keeps a PRN input for them (§ 6.2).
- A rate limit on the lookup. The user decided against it.
- A `pg_trgm` index or any Postgres extension. The user chose a plain `ILIKE` scan (§ 4).
- A total count in the list response.

Anti-goals (a failure even if the feature works):
- An org admin can see the name or the email of a user who has no membership in the admin's scope,
  other than through the exact-email lookup.
- The exact-email lookup gives an org admin the external identities (issuer, subject) of a user.
- A lookup leaves no audit record.

## 3. Constraints

- IAM can run on an operator's own Postgres. The IAM migrations use no extension today. This work
  adds no extension.
- Users are global to the IAM instance. The `user` table (`m0001`) has `email` (unique) and
  `display_name`, and no organization column. A user belongs to a node only through a `membership`
  row (`m0002`: `principal_id`, and one of `org_id`, `team_id`, `project_id`).
- IAM stays the authority. The console uses `mayI()` only to decide what to show.
- Proto changes follow ADR-0004 (`contracts/` is the source; buf generates the bindings) and need
  `buf format -w`. `buf breaking` must pass: add fields and RPCs only.
- The audit log holds personal data (emails) today and is Root-only. The new audit records hold an
  email too.

## 4. Approaches considered

1. **Prefix search with B-tree indexes on `lower(email)` and `lower(display_name)`.** No extension,
   every query uses an index. "berg" does not find "Anna Berg".
2. **Substring search with a `pg_trgm` GIN index.** Fast substring search. The migration needs
   `CREATE EXTENSION pg_trgm`, so an install without that privilege fails to start.
3. **Substring search with `ILIKE '%term%'` and no new index.** The same results as approach 2, no
   extension. Each search reads the whole `user` table (or the scoped member set).

**Chosen: approach 3** (the user's choice). It gives substring search and needs no Postgres extension. Non-ASCII case folding needs a UTF-8 locale or ICU collation on the IAM database (see below).
The cost is a full scan, which is acceptable for some thousand users. A later change can add
approach 2's index with no API change, because the RPC contract does not say how the match is made.

The match is `lower(col) LIKE lower($1)` on the email and the display name. Non-ASCII case folding
needs an operator prerequisite: the IAM database must use a UTF-8 locale or an ICU collation. A
`C` database folds only ASCII letters, so `ÄNNA` does not match `änna` there.

## 5. Backend (IAM)

### 5.1 `SearchUsers` (new RPC in `UserService`)

Request: `query` (string), `scope_prn` (string, optional), `cursor` (string), `limit` (uint32,
0 means 50, server maximum 200). Response: `repeated UserSummary users`, `next_cursor`.

`UserSummary` is a new message: `prn`, `email`, `display_name`, `status`. It has no external
identities. (`User` stays as it is for `FindUserByEmail`.)

Match: `lower(email) LIKE '%q%' OR lower(display_name) LIKE '%q%'`, with `q` the trimmed, lowercased
query. The server escapes `%`, `_` and `\` in `q`. An empty query lists all users in scope.
The search covers users of every principal status; the result shows the status. It covers users
only, not service accounts (the query reads the `user` table). Order: `lower(display_name), prn`
(`display_name` is `NOT NULL`, so no null case). The cursor is opaque and keyset-based on those two values, as
for the audit and dead-letters lists. A bad cursor gives `invalid-cursor`.

Authorization:
- `scope_prn` empty: the caller needs the new action `SearchUsers` at Root. Only the Root role gets
  it. This is the directory search.
- `scope_prn` set to an org, team or project PRN: the caller needs `ListMemberships` on that node.
  The result holds only users who have a membership on that node or on a node below it. An archived
  node is treated like any other node. (My call.) This shows nothing new to the caller. Role grants
  are Cedar templates with `resource in ?resource`
  (`rs/crates/libs/paigasus-iam-core/src/authz/roles.rs:411`, `:427`), so `ListMemberships` on a
  node also allows `ListMemberships` on every node below it. The caller can already read each of
  those member lists one by one. A test must pin this: if a later change stops the grant from
  covering child nodes, the scoped search must stop covering them too.
- A `scope_prn` that is not a tenancy node gives `invalid-argument`. A node that does not exist gives
  `not-found`. As in `ListMemberships` (`grpc/tenancy.rs:668-676`), the service loads the node
  first and checks the permission on the stored PRN after. So an unpermitted caller also gets
  `not-found` for an unknown node. This is the existing behaviour, and this work does not change it.

A read: no audit record, as for `FindUserByEmail` today.

### 5.2 `LookupUserForMembership` (new RPC in `UserService`)

Request: `node_prn`, `email`. Response: `UserSummary user`.

- The caller needs `AttachMembership` on `node_prn`. This is the same permission as the "Add member"
  form. No other permission is checked.
- The email is parsed with the same `parse_email` as `FindUserByEmail` (exact match, the stored
  normal form). No partial match.
- No user: `not-found`. A malformed email: `invalid-argument`.
- The response is `UserSummary` only. External identities stay behind `FindUserByEmail` (Root).

### 5.3 The audit record of a lookup

Every `LookupUserForMembership` call that reaches the user table writes one audit record, for a
hit and for a miss. A miss is recorded because the risk is that an admin tests a list of emails.
(My call.) A call that stops before the user table writes no lookup record: a permission deny, a
node that does not exist, or a malformed email. None of these tells the caller anything about a
user. Order in the service: load the node, permission check on the stored PRN, parse the email, read
the user, write the record, return.

- `action`: `LookupUserForMembership`. `resource_prn`: the node. `outcome`: `Committed`.
- `detail`: `{ "email": <the parsed email>, "found": true|false, "user_prn": <PRN or absent> }`.
- The record is written in its own unit of work before the response is sent. If the audit write
  fails, the RPC fails (`unavailable`, reason `store-unavailable`, through a new `TenancyError`
  variant) and returns no user. No lookup result leaves IAM without its
  record.
- A call refused by the permission check writes no lookup record. (The existing authorization
  path decides what it records for a deny; this work does not change it.)

The audit page lists the record with no change, because it shows every action.

### 5.4 Other backend changes

- New `Action` variants `SearchUsers` and `LookupUserForMembership` in
  `rs/crates/libs/paigasus-iam-core/src/authz/action.rs`, and the Cedar schema. The Root
  role (`platform_admin`) template has no action list, so its policy does not change. `LookupUserForMembership` is an audit action name only; its check is `AttachMembership`.
  The builder decides if it needs an `Action` variant or only a wire string.
- HTTP twins for both RPCs, if every `UserService` RPC has one today (`FindUserByEmail` has
  `POST /v1/users/find-by-email`). Follow that pattern.
- The repository query lives in the persistence adapter next to `pg_identity_links.rs`, with a fake
  in `application/fakes.rs`.
- No migration. No new index.

## 6. Console (`ts/apps/iam-console`)

### 6.1 Users page (Root only)

- Route `(console)/users/page.tsx`. Nav entry "Users" in the "Directory" group, shown when
  `mayI('SearchUsers', ROOT_PRN)` says yes (the same pattern as Audit in `lib/nav.ts`).
- A search field in a GET form (`?q=`), so a search is a URL. Cursor paging (`?cursor=`) with the
  existing cursor helpers in `lib/paging.ts` and the shared href-based `Pager` of § 6.3, which
  covers offset and cursor paging.
- A table (`@paigasus/ui` `table.tsx`): display name, email, status, PRN. No row link yet; the user
  detail page is item 3.
- Empty result: the shared `empty-state.tsx`. An IAM error: the existing page-error pattern.

```
Users
[ search by name or email ........ ] [Search]
Name          Email             Status   PRN
Anna Berg     anna@x.io         active   prn:...:user/…
…
                                           [Next →]
```

### 6.2 The user picker in "Add member"

The PRN text field becomes a picker (`@paigasus/ui` `combobox.tsx`) with three ways to choose:

1. **Search** (two or more characters typed): the console calls `SearchUsers`.
   - Root: with no scope, so all users.
   - Other users: with `scope_prn` = the organization of the current node. The page already has
     the organization: it is the `[org]` segment of every node route
     (`orgs/[org]/teams/[team]/…`), and `tenancy-path.ts` and `node-ref.ts` build PRNs from it.
     No new request field is needed. If IAM refuses that
     (the caller cannot list the org's members), the picker shows no search results and offers
     only (2). (My call: a team admin usually adds a person who is already in the organization.)
2. **Exact email**: when the typed text is a valid email and the search has no match, the picker
   shows one entry "Find <email>". Choosing it calls `LookupUserForMembership(node, email)`. A miss
   shows "No user has this email."
3. **PRN**: a small "Enter a PRN" toggle keeps today's text field, for service accounts.

The chosen user shows as name and email. The form still posts `principalPrn`, so the attach action
and IAM's `AttachMembership` do not change. Search calls go through a Server Action (or a route
handler) in the BFF; the browser never calls IAM. The builder picks between the two.

### 6.3 Shared pager

`ts/apps/iam-console/app/_components/pager.tsx` and `ts/apps/gateway-console/app/_components/pager.tsx`
are two copies. Move one into `@paigasus/ui` and use it from both consoles and the new Users page.
If the two copies differ, keep the behaviour of both and say how in the PR.

## 7. Tests

- IAM: unit tests for both services with the fakes: the permission checks (Root, scoped, denied), the
  scope filter (a user in another org is not returned), escape of `%` and `_`, cursor order, and the
  audit record for a hit and a miss. A failed audit write fails the lookup.
- IAM: one Docker-backed Postgres test for the scoped query (org, team and project memberships) and
  the keyset cursor.
- Console: vitest for the picker states and the nav entry; Playwright tests on the kind e2e for
  "Root searches a user" and "org admin adds a member by exact email". Kind has no Root user
  today, so the tests add a second realm user, `paigasus-kind-root`, as a bootstrap admin.
- Mutation check per the repo rule: remove the scope filter and the audit write; a test must fail
  for each.

## 8. Left to the builder

- Proto field numbers and message placement in `iam.proto`.
- The cursor encoding.
- Server Action or route handler for the picker search; debounce timing.
- Whether `LookupUserForMembership` needs an `Action` variant.
- Error copy, within the existing `error-copy.ts` pattern.
