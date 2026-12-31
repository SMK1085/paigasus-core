# SMA-1134: server-side sort and filter for the console list APIs

**Date:** 2026-12-31
**Linear:** SMA-1134
**Builds on:** ADR-0038 (the `DataTable` layer), ADR-0018 (Connect-ES over gRPC),
`docs/superpowers/specs/2026-12-30-sma-1133-ui-data-table-design.md`
**Status:** approved by Sven on 2026-12-31, after the builder check and the spec challenge (section 15)

## 1. Intent

The three consoles show 15 server-paged tables. The browser has one page of rows, so the browser
cannot sort or filter these lists correctly. The `DataTable` server mode shows only a pager today.

This work gives the servers a sort and a text filter, and gives the `DataTable` server mode the
controls for them. A server-paged table then looks and works like a complete table for sort and
filter.

## 2. Decisions that Sven made (2026-12-31)

1. **No server grouping for now.** Grouping stays a control of complete tables.
2. **Contract approach A:** typed fields for each list. Each list request gets its own sort-field
   enum. One shared direction enum is in `common/v1`. Filters stay typed fields on each request.

3. **The audit list reports its time window** (section 7.3, option 1).

All other decisions in this document are calls of the author. Section 11 lists them.

## 3. Goals, non-goals, anti-goals

**Goals**

- One contract form for sort and text filter on the list RPCs of sections 7 and 8 (section 5). A
  later list uses the same form.
- A cursor that holds the sort key (section 6).
- The IAM lists and the agent host lists get the parameters (sections 7 and 8).
- The `DataTable` server mode shows a sort control and a filter box (section 9).
- Each console loader sends the parameters (section 10).
- The two consoles with offset paging use one rule for the next page (section 10.3).

**Non-goals**

- Server grouping (decision 1).
- The members table of iam-console. The console reads all rows (maximum 1000) and already filters
  and sorts them in Node. It has no single list RPC.
- The HTTP versions of the lists in IAM and the agent host, for now. Their behaviour does not
  change. Their adapters pass the default sort to the shared repositories.
- A sort on a value that the server does not store: the computed status of a team, a project or an
  API key, and the person name of an inbox principal (the name is in IAM, the inbox is in the agent
  host).
- A sort of the inbox list (`ListOperatedInboxes`). Its two counts are computed for each row of
  each page, no index serves an order on them, and the server drops rows after the SQL.
- A sort of the audit list (section 7.3).
- Other lists: `ListMemberships`, `ListRoleGrants`, `ListInvitations`, `ListPolicies`.
- New filters with a list of values in a column (`filter: 'select'` in the SMA-1133 spec).
- A total row count for a list.
- A change to how IAM cursor lists find the last page (`next_cursor` on a full page).

**Anti-goals**

- No sort or filter in the browser on a server-paged list (SMA-1133 spec, line 61).
- No text from a request in an SQL statement. A sort field selects one fixed SQL order.
- No sort or filter on a field that the caller cannot read. Example: the URL of an external agent
  is redacted for a caller with only `ReadAgents`.
- No silent change of the default order of a list. A request without the new fields gets the same
  rows, the same order and the same cursor format as today.

## 4. Current state

Source: two read-only surveys of the worktree on 2026-12-31, and the spec challenge. Paths are
from the repository root.

- All 15 lists read from Postgres. IAM owns 9 (`contracts/proto/paigasus/iam/v1/iam.proto`). The
  agent host owns 6 (`contracts/proto/paigasus/agents/v1/agents.proto`). The gateway service owns
  none: gateway-console calls IAM.
- No shared paging message exists. There are three field styles: `page_size`/`page_token` (agent
  host), `limit`/`cursor` (IAM cursor lists), `limit`/`offset` (IAM offset lists).
- `contracts/buf.yaml` uses `FILE` rules. A new field, enum or file is permitted. A change to a
  field that exists is refused.
- No `order_by` or sort enum exists in `contracts/`.
- The cursors: a bare uuid (dead letters, audit), base64url JSON `{"n","p"}` (user directory),
  token `v1` (agents, external agents, inboxes of one agent), token `v2` (operator lists). No
  cursor holds a sort field.
- The IAM repository ports are in the crate `paigasus-iam-core` (`src/ports.rs`, `src/audit.rs`,
  `src/dead_letter.rs`). The service crate implements them.
- `DataTable` server mode (`ts/packages/paigasus-ui/src/data-table/data-table.tsx`) shows the pager
  and the `toolbar` slot only. `mode` is `{ kind: 'server'; pager: PagerProps | null }`.
- The pages build all links on the server and pass plain data. All list state is in the URL.
- iam-console requests 50 rows and shows "Next" for exactly 50 rows. gateway-console requests 51
  rows and shows 50. Each has its own paging helpers in `lib/paging.ts`.

## 5. The contract

### 5.1 Shared part

New file `contracts/proto/paigasus/common/v1/list.proto`:

```proto
// The direction of a list sort. One meaning for all list RPCs.
enum SortDirection {
  SORT_DIRECTION_UNSPECIFIED = 0;
  SORT_DIRECTION_ASC = 1;
  SORT_DIRECTION_DESC = 2;
}
```

`iam.proto` and `agents.proto` import it. `agents.proto` does not import `common/v1` today.

### 5.2 Rules for each list request

1. A list request gets two new fields: `<List>SortField order_by` and
   `paigasus.common.v1.SortDirection order_direction`.
2. The enum `<List>SortField` is in the file of its service. Value 0 is
   `<LIST>_SORT_FIELD_UNSPECIFIED`. It means the default sort of the list, which is the order of
   today.
3. The two fields are set together or not at all. `order_by` set with `order_direction`
   UNSPECIFIED is refused. `order_by` UNSPECIFIED with `order_direction` set is refused. So no
   field has a default direction.
4. Each enum has one value that names the column of the default sort. A caller can then ask for the
   default sort explicitly, or for its opposite direction.
5. An enum number that the server does not know is refused. The server never falls back to the
   default sort for an unknown value.
6. The server changes each request to one **effective sort**: a field and a direction. A request
   with no sort fields has the default sort of the list as its effective sort.
7. Each sort has a tiebreak in the same direction, so the order is total. The tiebreak is the row
   id. For the user directory it is the PRN of the principal, as today.
8. A text sort uses `lower(<column>) COLLATE "C"`. This is the order of the user directory today.
   Section 7 names one exception.
9. A sort on a column that can be NULL puts the NULL rows last in both directions for an offset
   list. A cursor list sorts only on a column that is NOT NULL, or on an expression that is never
   NULL.
10. A sort column can change between two page requests (a name, `updated_at`, `last_used_at`). A
    reader can then miss a changed row or see it two times. This is accepted. The proto comment of
    each such sort field says so.
11. A list with a text filter gets `string query`. Empty means no filter. The server trims it,
    refuses more than 200 characters, refuses a NUL character, and matches it as a substring
    without case, with `LIKE` and an escape, as `SearchUsers` does today. The comment of the field
    names the columns that it reads.
12. Typed filters stay as they are.
13. The server checks the sort fields, the query and the cursor after the authorization of the
    request. A caller without permission gets the same error for each value of these fields. The
    audit list and the dead-letter list parse their cursor before the authorization today. Pull
    request 1a moves that parse behind the authorization.

### 5.3 Errors

- New code `invalid-sort` in `common/v1/error.proto`: gRPC `INVALID_ARGUMENT`. It covers rule 3 and
  rule 5.
- A query that is too long or holds a NUL uses the code that `SearchUsers` returns today for these
  conditions.
- A cursor that does not agree with the request uses `invalid-cursor` (section 6).

### 5.4 Compatibility

All changes are additions, so `repo:breaking` passes. A client that does not send the new fields
gets the behaviour of today.

A new console that calls an old server gets the default sort and an unfiltered list. The table then
shows a sort arrow and a filter value that the server did not apply. The chart has a separate image
tag for each console and each service, so this state is possible when an operator upgrades a
console before its service. This is accepted: each pull request of section 13 that changes a
console merges after the pull request of its service, and one release holds both.

## 6. Sort and cursor paging

1. The server first makes the effective sort of the request (rule 5.2.6).
2. **Default effective sort:** the server makes and accepts only the cursor format of today. It
   does not matter if the request named the default sort explicitly or sent no sort fields. A
   cursor that a client holds across the deployment stays valid.
3. **Each other effective sort:** the server makes and accepts only the new format (rule 5). The
   cursor holds the sort field number and the direction. They must be equal to the effective sort.
4. Each other pair is `invalid-cursor`: an old cursor with a non-default sort, a new cursor with
   the default sort, a new cursor whose sort differs from the request.
5. The new IAM format is base64url without padding of the JSON
   `{"v":2,"s":<sort field number>,"d":<1|2>,"k":"<sort value>","i":"<tiebreak value>"}`.
   - `k` for a time is the decimal text of the epoch microseconds, as an `i64` with a range check.
     This is the encoding of the agent host (`paigasus-agent-host/src/application/operator/cursor.rs`).
   - `k` for a text is the folded value that the SQL returned for the last row. Rust does not fold
     it again.
   - `i` is the row id as a uuid, or the PRN for the user directory.
   - The server binds `k` and `i` as typed SQL values.
   - An unknown `v`, `s` or `d`, a bad uuid, a time out of range and a NUL give `invalid-cursor`,
     never a server error.
6. The next page is a keyset query: `(sort value, tiebreak) > (k, i)` for ascending, `<` for
   descending.
7. A cursor is not signed, as today. It is a position only. Each query applies the scope and the
   authorization of the request again, so a changed cursor cannot widen a result.
8. An IAM cursor does not bind the filters, as today. A keyset position with a changed filter is
   still a correct position.
9. An offset list has no cursor. The sort changes only the `ORDER BY`.
10. The console drops the cursor or the offset when the sort or the query changes (section 10).

**Layers in IAM.** The sort enums, the direction and the decoded keyset position are types of
`paigasus-iam-core`, next to the ports that use them. The base64url codec and the `invalid-cursor`
mapping are in the application layer of the service. One codec serves the three IAM cursor lists.

**Agent host.** Its tokens follow rules 1 to 4. Section 8 gives the details.

## 7. IAM lists (pull request 1a)

### 7.1 Fields

| List | RPC | Sort fields | Default sort | `query` reads |
|---|---|---|---|---|
| Organizations | `ListOrganizations` | `CREATED_AT`, `NAME`, `SLUG` | `CREATED_AT` asc | name, slug |
| Teams | `ListTeams` | `CREATED_AT`, `NAME`, `SLUG` | `CREATED_AT` asc | name, slug |
| Projects | `ListProjects` | `CREATED_AT`, `NAME`, `SLUG` | `CREATED_AT` asc | name, slug |
| Service accounts | `ListServiceAccounts` | `CREATED_AT`, `NAME` | `CREATED_AT` asc | name |
| API keys | `ListApiKeys` | `CREATED_AT`, `EXPIRES_AT`, `LAST_USED_AT` | `CREATED_AT` asc | none |
| User directory | `SearchUsers` | `NAME`, `EMAIL` | `NAME` asc | exists today |
| Dead letters | `ListDeadLetters` | `RECORDED` (row id), `PARKED_AT` | `RECORDED` desc | none |
| Audit entries | `ListAuditEntries` | none | row id desc | none |

Each sort field has both directions.

### 7.2 Notes

- **Offset lists (first five).** Each list has a parent scope, or is small. They get no new index.
  The offset query scans the scope today. The implementer measures `ListOrganizations` with
  `EXPLAIN` on a table of 10 000 rows and adds an index only if the plan needs it.
- **User directory, `EMAIL`.** This is the exception to rule 5.2.8. The sort expression, the keyset
  and the cursor value use `lower(u.email COLLATE "C")`, which is the expression of the index
  `ix_user_email_lower`. It folds only ASCII letters. The tiebreak is the PRN from the joined
  `principal` table, so the index does not give the total order alone. A test runs `EXPLAIN` on
  this SQL. The in-memory double uses the same ASCII fold.
- **User directory, `NAME`.** It has no index today, and this work adds none. The old cursor
  `{"n","p"}` is the cursor of the default sort `NAME` asc.
- **Dead letters.** `PARKED_AT` can be NULL for a row from before migration `m0009`. The sort
  expression is `COALESCE(parked_at, 'epoch')`. A NULL row counts as the oldest row, and its cursor
  holds the epoch value. The implementer measures this sort with `EXPLAIN` on 10 000 parked rows
  and adds an index only if the plan needs it.
- **Doubles.** A changed port breaks each double of it. The in-memory repositories in
  `paigasus-iam/src/application/fakes.rs` implement each sort. The other doubles of the changed
  ports take the new parameter: `application/api_keys.rs`, `application/service_accounts.rs`,
  `application/authenticate_api_key.rs`, `application/audit.rs`, `adapters/authz/denial_audit.rs`
  and `tests/user_identities_pg.rs`. The plan confirms this list with the compiler.

### 7.3 Audit entries

The audit list gets no sort.

- Its order and its cursor use the row id, and its time column is `occurred_at`. The two orders can
  differ: a bootstrap grant is written with an old `occurred_at` and a new id. An arrow on the time
  column would then show a wrong picture.
- The ascending direction is not a cheap reverse. The time window filters on `occurred_at`, and the
  scan is on the id.

The audit list gets its filters in the console. The request has six filters that the console does
not send today: `actor_prn`, `resource_prn`, `action`, `outcome`, `from`, `to`.

**The hidden time window.** The server applies a default window of 90 days
when a request has no `from` and no `to`. It makes a longer range shorter (maximum 366 days) with
no message. A `from` field in the console makes this visible: an operator can read "no older
entries" as a fact when it is a limit.

- **Option 1 (Sven's decision):** `ListAuditEntriesResponse` gets two new fields, `effective_from` and
  `effective_to`. The page shows the window that the server used next to the table. This is an
  addition to the contract in pull request 1a.
- **Option 2 (not chosen):** no contract change. The filter form shows a fixed note that the server
  limits the time range. The console does not know the real limits.

## 8. Agent host lists (pull request 2)

| List | RPC | Sort fields | Default sort | `query` reads |
|---|---|---|---|---|
| Hosted agents | `ListAgents` | `CREATED` (row id), `NAME`, `UPDATED_AT` | `CREATED` asc | name |
| External agents | `ListExternalAgents` | `CREATED` (row id), `NAME` | `CREATED` asc | name |
| Inboxes of one agent | `ListInboxes` | `CREATED` (row id) | `CREATED` asc | none |
| Inbox events | `ListInboxEvents` | `RECEIVED_AT` | `RECEIVED_AT` desc | none |
| Inbox runs | `ListRuns` | `STARTED_AT` | `STARTED_AT` desc | none |
| Inboxes (attention) | `ListOperatedInboxes` | none | row id asc | none |

- **Tokens.** Token `v2` hashes the list name, its ids and its filters. A non-default effective
  sort adds the sort to the hash input. The default sort adds nothing, so a default token of today
  stays valid. The three `v1` lists get a new token version for a non-default sort. It holds the
  sort value: a time as epoch microseconds, a text as base64url, because a `v1` token is split on
  the `.` character.
- **`query` and tokens.** The agent host tokens bind their filters today. They bind `query` too. A
  token with a different `query` is `invalid-cursor`.
- **`ListRuns`.** It has two scopes with different SQL. The sort applies to the `inbox_prn` scope
  only, which is the scope that the console uses. The `agent_prn` scope refuses a non-default sort
  with `invalid-sort`.
- **Indexes.** The two time lists have an index in descending order. Postgres reads it backward for
  the ascending direction. A test runs `EXPLAIN` on the ascending SQL, as the tests for the
  descending SQL do today. No index serves the `NAME` order of the hosted agents or the external
  agents: the indexes that exist have a different expression. The plan of pull request 2 decides on
  an index with `EXPLAIN`. `UPDATED_AT` has no index.
- Pull request 2 gets its own plan. This section fixes its contract.

## 9. `DataTable` server controls (pull request 1b)

All new inputs are plain data. A server page can pass them (SMA-1133 spec, line 63).

```ts
type ServerSort = {
  /** null when the list has its default sort. */
  readonly current: { readonly columnId: string; readonly direction: SortDirection } | null;
  /** One link for each sortable column. The link gives the next sort state of that column. */
  readonly hrefs: Readonly<Record<string, string>>;
  /** Default true, as for the pager. */
  readonly prefetch?: boolean;
};

type ServerFilter = {
  readonly label: string;          // accessible name and placeholder
  readonly name: string;           // name of the query parameter
  readonly value: string;
  /** The full path with the zone prefix. Omitted: the form submits to the current path. */
  readonly action?: string;
  /** Parameters that the form must keep. It never holds the cursor or the offset. */
  readonly keep: Readonly<Record<string, string>>;
};

// mode.kind === 'server'
{ kind: 'server'; pager: PagerProps | null; sort?: ServerSort; filter?: ServerFilter }
```

- A column is sortable in server mode when `sort.hrefs` has its column id. The column option
  `sort` has no effect in server mode, as today.
- A sortable header in server mode renders a link, not a button. It has the look, the arrow and the
  `aria-sort` of `SortableTableHead`. The two share their markup.
- **The cycle** of a column in server mode is: ascending, descending, off. "Off" is a link with no
  `sort` parameter, which gives the default sort of the list. Complete mode has no off state. The
  difference is deliberate: the default sort of some server lists is on a column that the table
  does not show, so the user needs a way back to it.
- `filter` renders a GET form in the toolbar, with the look of the filter box of complete mode. It
  works without JavaScript. Server mode always shows the box. Complete mode hides its box for 10
  rows or fewer; server mode does not, because the user must be able to clear a filter.
- When `filter.value` is not empty and the list has no rows, the table shows a no-match text, not
  the empty state of the page ("No organizations").
- The `toolbar` slot stays for the typed filter forms of a page.
- A development build throws when `sort.hrefs` or `sort.current` names a column id that the table
  definition does not have.
- A row keeps no state across a sort, because a sort is a navigation. This is the behaviour of a
  page change today. The hazard in the SMA-1137 spec (lines 486 to 488) is about a browser
  grouping and does not apply.

## 10. Console wiring (pull requests 1c, 1d and 2)

### 10.1 URL form

- One parameter for each table: `sort=<columnId>` for ascending, `sort=-<columnId>` for
  descending. A page with two tables uses a prefix, as its paging parameters do: `saSort` and
  `keySort` in gateway-console, `sort` and `externalSort` on the agents page.
- The text filter uses `q`, as the users page does today, with the same prefix rule.
- A page maps a column id to a sort-field enum value in one table next to its loader. This map is
  the list of sortable columns. No capability comes from the server at run time.
- An invalid `sort` value follows the rule of the console for a bad parameter: an error page in
  iam-console, a silent default in agents-console and gateway-console.
- Each link builder with an explicit parameter list keeps `sort` and `q`. The survey names them:
  the `keep` objects of the agents pages, `frameKey` and the paging query of the dead-letter page,
  `selectHref`, `toolsHref` and `ServiceAccountFrame` in gateway-console. Each typed GET filter
  form keeps the sort in a hidden input.
- **Dead letters.** The object `kept` of the page is the paging query and also the scope of the
  bulk replay form today. This work makes two objects. The paging query keeps `sort`. The scope of
  the bulk replay holds the typed filters only, and never the sort.
- A change of sort or query drops the cursor or the offset of that table.
- gateway-console sets `prefetch: false` on its sort links, as on its pager.

### 10.2 Shared helpers

One module holds the pure code that all three consoles need: the parser of the `sort` parameter,
the builder of `ServerSort` (current state, cycle and links), and the offset helpers of 10.3.

- Its home is `@paigasus/ui`, with its own import path. `ServerSort` is defined in that package,
  and `Pager` is there too. `@paigasus/console-core` is not possible: its rule is that each file
  under `src/` imports `server-only`, and gateway-console builds links in client code.
- The module has no `'use client'` directive and no `server-only` import, so a server page and a
  client file can both call it. It imports nothing from `next` and nothing from the table library.
- There is one implementation of the cycle.

### 10.3 One rule for the next page of an offset list

iam-console takes the gateway rule: request 51 rows, show 50, show "Next" only for more than 50.
One set of offset helpers in the shared module replaces `nextOffset`, `pageHref`, `listHref` and
`offsetPagerHrefs` of iam-console and `pageOf`, `linkHref` and `offsetPagerHrefs` of
gateway-console. Page 1 has no `offset` in its URL in both consoles.

iam-console has more users of the 50-row rule: `childCountValue`, which shows "50+" for exactly 50
rows, and the `cut` flag of the roles page. They take the 51-row rule too, so a count and a pager
on one page agree. The plan lists each user from the code.

### 10.4 Tables

| Table | Console | Sort columns | Filter box | Other |
|---|---|---|---|---|
| Organizations, teams, projects | iam | name, slug | yes | |
| User directory | iam | name, email | exists; moves to `mode.filter` | |
| Audit entries | iam | none | no | new typed filter form; shows the effective window |
| Dead letters | iam | id, parkedAt | no | typed form stays |
| Service accounts | gateway | name, created | yes | |
| API keys | gateway | created, expires, lastUsed | no | |
| Hosted agents | agents | name, updated | yes | pull request 2 |
| External agents | agents | label | yes | pull request 2 |
| Inboxes of one agent | agents | created | no | pull request 2 |
| Inbox events | agents | receivedAt | no | pull request 2 |
| Inbox runs | agents | startedAt | no | pull request 2 |
| Inboxes (attention) | agents | none | no | no change |
| Members | iam | no change | no change | out of scope |

### 10.5 Test backends

The list handlers in `ts/packages/paigasus-console-core/testing/dev-world.ts` and in the e2e
worlds of each console implement `order_by`, `order_direction` and `query` for the lists of the
pull request. The handlers `listOrganizations`, `listTeams` and `listProjects` of the dev world
ignore `limit` and `offset` today. They must page, because the 51-row rule reads the row count.

A fake that ignores the sort makes an e2e test pass for a wrong reason. So each e2e test of a sort
uses rows whose default order differs from the sorted order.

## 11. Calls of the author

Sven saw the first versions of calls 1 to 7 in the conversation and did not change them. They are
not his decisions. Calls 8 to 14 are new in this document.

1. The cursor rules of section 6, with the old format for the default sort.
2. Only stored columns are sortable. The lists and fields of sections 7 and 8.
3. The text filter is one `query` field. The audit filters that exist get a form in the console.
4. The members table is out of scope.
5. The HTTP list versions do not change, for now.
6. Both consoles use the gateway rule for the next page.
7. The order of delivery (section 13). It changed after the challenge: four pull requests in
   place of one for the IAM part.
8. The URL form `sort=-column`, and capability as a static map in the console.
9. No new index for the offset lists and for the user directory `NAME` order, with two
   measurements (section 7.2).
10. `order_by` and `order_direction` are set together. No field has a default direction.
11. The audit list gets no sort.
12. The server cycle has an off state.
13. A sort column that changes between pages is accepted (rule 5.2.10).
14. The sort of `ListRuns` applies to the inbox scope only.

## 12. Tests

**Rust (each list of the pull request)**

- A Postgres test for each sort field and both directions. It reads all pages of a data set that
  has equal sort values, and asserts that each row comes one time and in the correct order. The
  data set has names with non-ASCII letters, and two times that are 1 microsecond apart.
- The cursor pairs of section 6: an old cursor with an explicit default sort is accepted; an old
  cursor with a non-default sort, a new cursor with the default sort, and a new cursor of a
  different sort each give `invalid-cursor`.
- A new cursor with an unknown `v`, `s` or `d`, a bad uuid, a time out of range or a NUL gives
  `invalid-cursor`.
- An unknown enum number and the two cases of rule 5.2.3 give `invalid-sort`.
- A caller without permission gets the permission error for a bad sort, a bad query and a bad
  cursor.
- A request with no new field returns the rows, the order and the cursor of the current tests. The
  current tests stay unchanged.
- `query`: a match without case, the `%` and `_` characters as literal text, more than 200
  characters refused, a NUL refused.
- The `EXPLAIN` tests of sections 7.2 and 8.
- These suites need Docker. Run them with `PAIGASUS_REQUIRE_DOCKER=1`, which makes a skip fail
  (`rs/CLAUDE.md`).

**TypeScript**

- Unit tests of the shared module: the parser, the cycle with its off state, the dropped cursor
  and offset, the kept parameters, the 51-row rule.
- `DataTable`: a sortable header in server mode is a link with the correct `aria-sort`; the filter
  form submits the kept parameters and no cursor; the box shows for a list of 3 rows; the no-match
  text; the development check throws for an unknown column id.
- Dead letters: the scope of the bulk replay form never holds the sort.
- One e2e test for each console: sort a table, go to page 2, and see that the order continues.

**Gates.** A proto change needs `contracts:generate` and the committed generated code. Run the full
gate graph of the root `CLAUDE.md` before a push.

## 13. Delivery

An ADR comes first. A new Notion ADR records the contract form (sections 5 and 6) before code, as
`CONTRIBUTING.md` requires. It is written after approval of this document.

| Pull request | Content | Depends on |
|---|---|---|
| 1a | `common/v1/list.proto`, `invalid-sort`, the IAM lists (section 7), the audit window fields | the ADR |
| 1b | `DataTable` server controls (section 9), the shared module (10.2) | none |
| 1c | iam-console: the paging rule (10.3), the sort and filter wiring, the audit filter form | 1a, 1b |
| 1d | gateway-console: the shared offset helpers, the sort and filter wiring | 1a, 1b |
| 2 | the agent host lists (section 8) and agents-console | 1b |

- 1a and 1b are independent. Each of the five pull requests gets its own plan.
- The first run of the feature pipeline delivers 1a.
- Linear can close the issue when one of these pull requests merges. The author then moves it
  back to In Progress by hand, until pull request 2 merges.

## 14. Left to the implementer

- The Rust type names and the module layout of the sort values and the cursor codec, inside the
  layer rule of section 6.
- The exact SQL of each sort, inside the rules of 5.2 and section 6.
- The import path of the shared TypeScript module in `@paigasus/ui`.
- The layout of the audit filter form.
- An index for `ListOrganizations` or for the `PARKED_AT` sort, if a measurement shows the need.

## 15. Review record

Two reviews read the first draft on 2026-12-31: a builder check, and the spec challenge. The
verdict of the challenge was **approve with changes**: 1 blocker, 7 major findings, 12 minor
findings, 4 questions.

**Changed in this revision**

| Finding | Change |
|---|---|
| Blocker: the cursor rules did not define an explicit default sort | The effective sort (5.2.6) and the four cursor rules of section 6. Tests for each pair. |
| A default direction for each field was not defined | The two sort fields are set together (5.2.3). |
| The `EMAIL` index claim was false for the general text rule | `EMAIL` uses the index expression, as a named exception (7.2). |
| The agent name index claim was false | The claim is removed. Pull request 2 decides with `EXPLAIN` (section 8). |
| The cursor value had no encoding | Epoch microseconds for a time, the SQL value for a text, typed binds, `invalid-cursor` for each bad part (6.5). |
| The audit ascending sort was slow, and wrong against the time column | The audit list gets no sort (7.3). |
| The hidden audit window | The response reports the effective window. Sven decided this (7.3). |
| The sort type was in a layer that the ports crate cannot use | The types are in `paigasus-iam-core` (section 6). All doubles are named (7.2). |
| The order of the checks, and the NUL rule | Rules 5.2.11 and 5.2.13. |
| `UPDATED_AT` contradicted the reason for the inbox exclusion | One rule for columns that change (5.2.10). The inbox exclusion has its real reasons (section 3). |
| The agent host token rule broke default tokens | The sort enters the hash only for a non-default sort. `query` binding, text encoding and the two `ListRuns` scopes are defined (section 8). |
| Pull request 1 was too large | Four pull requests in place of one (section 13). |
| Dead letters: one object for paging and for the replay scope | Two objects (10.1), with a test. |
| No way back to the default sort | The server cycle has an off state (section 9). |
| The filter box could hide, and the empty state was wrong | Server mode always shows the box, with a no-match text (section 9). |
| `ServerSort` had no `prefetch` option | Added (section 9, 10.1). |
| The paging rule named helpers that do not exist, and missed users | The real names, `childCountValue` and `cut` (10.3). |
| The shared module home was against the package rule | The home is `@paigasus/ui` (10.2). |
| The rollout text covered only the sort | 5.4 names the query case and the separate image tags. |
| The NULL order of `PARKED_AT`, and "the parked set is small" | A NULL row is the oldest. A measurement at 10 000 rows (7.2). |
| "Row id" was wrong for the user directory | "Tiebreak" (5.2.7, 6.5). |
| The goal was wider than the scope | Section 3. |
| `ServerFilter.action` could leave the zone | Optional, with the full path (section 9). |
| Tests | `PAIGASUS_REQUIRE_DOCKER=1`, more data cases, the dev world pages (section 12, 10.5). |

**Not changed**

| Finding | Reason |
|---|---|
| Question: use the new cursor format for all sorts and accept one `invalid-cursor` for each open page | The old format for the default sort keeps the current tests and the HTTP lists unchanged. The effective-sort rule removes the ambiguity at a small cost. |
| Add a capability flag for the rollout, as `iam.audit` has | The mixed state exists only when a console is upgraded before its service in one release. The cost of a flag for each list is higher than this risk. |
| Remove `UPDATED_AT` | A sort by the last change is the most useful order of the agent list. The skip is documented (5.2.10). |
