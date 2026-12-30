# SMA-1137: the iam-console tables on the DataTable layer

Status: draft, not approved. Date: 2026-12-30.
Parent design: `2026-12-30-sma-1133-ui-data-table-design.md` ("the layer design"). This document is
step 3 of its rollout. The model is `2026-12-30-sma-1136-agents-console-data-table-design.md`.

Short names: `IAM` = `ts/apps/iam-console`, `C` = `IAM/app/_components`, `P` = `IAM/app/(console)`,
`M` = `P/orgs/_members`, `UI` = `ts/packages/paigasus-ui`, `T` = `IAM/tests/unit`.

Marks: **[Given]** the task gave the decision. **[Call]** the author decided it, and the user can change
it. **[Fact]** read in the code at `7cfa6840e`. No test, build or browser ran for this document.

## Intent

SMA-1133 made one table layer (`@paigasus/ui/data-table`) and moved two tables of `IAM`. SMA-1136 moved
the tables of the agents console. This work moves the 10 tables of `IAM` that still use the old tools.
The old tools are the `Table` primitives, `SortableTableHead`, `TableFilter` and `useTableView`.

## Goals

- The 10 tables render through `DataTable`.
- No file in `IAM` imports `Table`, `TableHeader`, `TableBody`, `TableRow`, `TableHead` or `TableCell`
  from `@paigasus/ui`. No file imports `SortableTableHead`, `TableFilter` or `useTableView`.
- A user sees the same columns, cell content, links and row actions.
- Each table has an accessible name.
- Each row in the page payload holds only what its table needs.

## Non-goals

- Sort, filter and grouping of a server-paged list. SMA-1134 adds them.
- A change to `UI`, a new dependency or a lockfile change **[Given]**.
- Guard (f), the lint rule. SMA-1138 adds it and removes the old tools **[Given]**. This work removes no
  export of `@paigasus/ui`.
- Layout corrections of the invites table (see "Known points of SMA-1133").
- The "Roles" card of the user page. It is a list, not a table.

## Anti-goals

- A field in the payload that the page did not send before.
- A changed test id, or a weaker assertion with no replacement.
- An import of a Server Action, or a value import of a `server-only` module, in a definition file.
- A second copy of a cell part or of a pager rule.

## Current state [Fact]

| # | Table | File | Rows today | Pager today |
|---|---|---|---|---|
| 1 | Dead letters | `P/dead-letters/dead-letter-table.tsx` | `DeadLetterRow` | hand-made `<nav>`, cursor |
| 2 | Audit | `P/audit/page.tsx` | `AuditRow` | hand-made `<nav>`, cursor |
| 3 | Users | `P/users/page.tsx` | `UserRow` | `pagerFooter`, cursor |
| 4 | Members | `M/members-view.tsx` | `MemberRowView` | `pagerFooter`, offset |
| 5 | Teams | `P/orgs/[org]/teams/page.tsx` | `TeamRow` | `pagerFooter`, offset |
| 6 | Projects | `P/orgs/[org]/teams/[team]/projects/page.tsx` | project row | `pagerFooter`, offset |
| 7 | Roles | `P/roles/roles-table.tsx` | `RoleView` | none |
| 8 | Holders | `P/roles/[role]/holders-section.tsx` | `Holder` | none, cut at 50 |
| 9 | Identities | `P/users/[user]/user-sections.tsx` | `Identity` | none |
| 10 | Memberships | `P/users/[user]/user-sections.tsx` | `MembershipRow` | none, cut at 1000 |

The issue lists tables 1 to 8. Tables 9 and 10 came with SMA-1118 (pull request 805). They are an addition
to the list of the issue, because the done-when names every file of `IAM` **[Given]**.

More facts that the design uses:

- `P/orgs/page.tsx` and `M/invited-section.tsx` already use `DataTable`. They are the patterns.
- `SectionCard` makes the id of its title with an internal `useId`. No caller can read that id.
- Only table 7 is a client component. It gets the full `RoleView`, so `source` (the Cedar text) and the
  action list of each role go to the browser today.
- The dead-letter rows have the key `row.id` on a `Fragment`. The `<details>` element is in the second
  `<tr>` of that fragment.
- An offset after the end shows a table with only a header on the Teams and Projects pages.
- Members, orgs and the invites table are the only places of `IAM` with the layer. The Members pages load
  its code already, because `members-view.tsx` always imports `InvitedSection`.
- `IAM` has no test like `client-action-imports.test.ts` of the agents console.

## Constraints

- One `'use client'` file for each definition, with a module-level `defineDataTable<Row, Context>`
  constant. Rows are plain. Callbacks and request data go in `context` (`UI/README.md`, "Tables").
- `UI/README.md` line 41: "A `DataTable` shows its own pager. Do not put a pager in `footer`."
- Each field of `rows` and of `context` goes into the page payload.
- `lib/users.ts`, `lib/paging.ts`, the `load.ts` files, `M/model.ts` and `P/users/[user]/model.ts` import
  `server-only`. A definition file can use only `import type` from them.
- The change is only in `IAM` and `docs/` **[Given]**.

## Approaches

1. **The page renders `DataTable` with a definition from a client file (chosen) [Call].** This is the
   pattern of `P/orgs/page.tsx`. The dead-letter table keeps a small component, because three test files
   render or find it.
2. **A server wrapper component for each table, as in the agents console.** Nine of the ten tables have
   one user each. A wrapper would only pass props. Not chosen.
3. **Move only the eight tables of the issue.** The done-when then fails for `user-sections.tsx`, and
   SMA-1138 could not remove the old tools. Not chosen.

## Design

### 1. Files [Call]

| # | Definition file | Export | Row type | Context type |
|---|---|---|---|---|
| 1 | `P/dead-letters/dead-letter-table-definition.tsx` | `deadLetterTable` | `DeadLetterRow` (type import) | `{ canReplay: boolean }` |
| 2 | `P/audit/audit-table.tsx` | `auditTable` | `AuditRow` (type import) | none |
| 3 | `P/users/users-table.tsx` | `usersTable` | `UserTableRow` | none |
| 4 | `M/members-table.tsx` | `membersTable` | `MemberTableRow` | `MembersContext` |
| 5 | `P/orgs/[org]/teams/teams-table.tsx` | `teamsTable` | `TeamTableRow` | none |
| 6 | `P/orgs/[org]/teams/[team]/projects/projects-table.tsx` | `projectsTable` | `ProjectTableRow` | none |
| 7 | `P/roles/roles-table.tsx` (same file) | `rolesTable` | `RoleTableRow` | none |
| 8 | `P/roles/[role]/holders-table.tsx` | `holdersTable` | `HolderTableRow` | none |
| 9 | `P/users/[user]/identities-table.tsx` | `identitiesTable` | `Identity` (type import) | none |
| 10 | `P/users/[user]/memberships-table.tsx` | `membershipsTable` | `MembershipTableRow` | none |

- `dead-letter-table.tsx` keeps the component `DeadLetterTable`. It has no directive. It takes `rows`,
  `canReplay` (default `true`, as today) and `pager`. `pager` is REQUIRED: `PagerProps | null` **[Given]**.
- The component `RolesTable` goes away. `roles-table.tsx` holds the definition, and the page renders it.
- Teams and Projects have two files with the same shape. They link to different levels, and a shared
  file would join two routes **[Call]**.

### 2. Rows

All fields are `readonly`. All values are strings, numbers, booleans or `null`, except `menu`.

```ts
type UserTableRow = { prn: string; href: string | null; name: string; email: string; status: string };
type MemberTableRow = {
  principalPrn: string;
  name: string;
  href: string | null;
  statusLabel: string | null;
  email: string;
  roleKeys: readonly string[];
  menu: MemberRowView | null;
};
type MembersContext = {
  node: { prn: string; name: string; level: NodeLevel };
  rolesKnown: boolean;
  editRoles: FormAction;
};
type TeamTableRow = { prn: string; href: string | null; name: string; slug: string; status: string };
type ProjectTableRow = { prn: string; href: string | null; name: string; slug: string; status: string };
type RoleTableRow = { key: string; label: string; scope: string; description: string; actionsText: string; actionsRank: number | null };
type HolderTableRow = { grantId: string; principalPrn: string; name: string | null; email: string | null };
type MembershipTableRow = { id: string; nodePrn: string; organization: string; node: string; since: string | null };
```

What the server computes, and what each row must not hold:

| # | Computed on the server | Must not be in the row |
|---|---|---|
| 1 | nothing new. The table shows all 11 fields of `DeadLetterRow` | any other field of the proto entry |
| 2 | nothing new. The table uses all 7 fields of `AuditRow` | `determiningPolicies`, `detailJson` |
| 3 | `href` from `userHref`, `name` from `personName(user, user.prn)` | `displayName` as a separate field |
| 4 | `href`, `name`, `statusLabel`, `email` text, `roleKeys`, `menu` | grant ids and the membership id of a row with no menu |
| 5, 6 | `href`, `status` from `statusColumnLabel` | the lifecycle object |
| 7 | `actionsText`, `actionsRank` | `source`, the action list, any policy object |
| 8 | nothing new | the role key and the scope of the grant |
| 9 | nothing new | the audit data of the identity |
| 10 | `organization` and `node` from `nodeCells` | the map of organization names |

- `DeadLetterRow`, `AuditRow` and `Identity` are the types of the loaders. The loaders build them field by
  field. A second type with the same fields adds nothing **[Call]**. The payload tests pin their keys.
- The page builds each other row field by field. A spread of a loader row is not permitted.
- `href` of a member is not `null` only if `view.canSearchAll` is true, the user is found, and `userHref`
  gives a path. This is the rule of today.
- `menu` is the `MemberRowView` of the row if `actions.editRoles` or `actions.remove` is true. If not, it
  is `null`. `MemberRowActions`, `EditRolesDialog` and `RemoveMemberDialog` read `principalPrn`, `kind`,
  `user`, `membershipId`, `grants` and `actions`, so they keep their input type **[Call]**.
- `menu` is the same object as the loader row, not a copy. `EditRolesDialog` compares row objects to see
  that a refreshed page arrived.
- `actionsRank` is `null` for an unknown list, `Number.MAX_SAFE_INTEGER` for "All", or the count. The
  rule moves from `roles-table.tsx` to a function `toRoleTableRow` in `P/roles/model.ts`.

### 3. Modes and controls

| # | Mode | `sort` | `filter` | `group` |
|---|---|---|---|---|
| 1-6 | server, with `mode.pager` | none | none | none |
| 7 Roles | complete, `truncated` from the loader | all four | Role (label and key), Description | "Can be granted on" |
| 8 Holders | complete, `truncated: cut` | all three | all three | none |
| 9 Identities | complete, `truncated: false` | all three | Issuer, Subject | none |
| 10 Memberships | complete, `truncated` from the loader | all three | Organization, Node | Organization |

Reasons for the controls **[Call]**:

- The layer design gives `sort` to each column with a value and `filter` to each text column.
- Roles: the filter does not read "Can be granted on", as today. The group control gives that view. The
  label stays "Filter roles" (`filterLabel`). The "Actions" column sorts by `actionsRank`.
- Holders: each holder has a different name, email and principal, so a group has one row. No grouping.
  The Name column reads "Service account" for a `null` name, for the sort and for the filter.
- Identities: a person has few identities, so a grouping by issuer has no use. "Linked" is a date, so the
  filter does not read it.
- Memberships: a person can have many nodes in few organizations, so a grouping by organization is
  useful. "Node" has almost only different values, so it has no grouping.

The filter labels of tables 8, 9 and 10 are "Filter holders", "Filter identities" and "Filter
memberships". The label of each group select is the default "Group by".

The layer shows the filter only with more than 10 rows, and the group select only with two or more rows.

A complete table has browser pages of 50 rows. Tables 7, 9 and 10 use this default. Table 8 never has a
second page, because the loader reads at most 50 holders. At exactly 50 rows it counts as cut, as today,
so it has no controls.

`groupLabel` of the layer gets only the value. Two organizations with the same name are thus one group.
The rows still show the node, and its `title` holds the full PRN. This limit is accepted **[Call]**.

### 4. Columns and cells

Each column keeps its header text, its cell content, its elements and its class names.

- Audit and Dead letters keep `DateTime` and `<code className="text-xs">`.
- Holders keeps `<span dir="auto">` for a name, "Service account" and "—".
- Identities keeps `break-all` through `cellProps`, and `<bdi dir="ltr">` in the cell.
- Memberships keeps `<bdi>` for the organization and `<span title={nodePrn}>` for the node.
- Users and Members keep `ZoneLink` with `prefetch={false}`. Teams and Projects keep the default prefetch.
- The Role link stays `/iam/roles/{encodeURIComponent(key)}`, made in the cell. It needs no server helper.
- The "Actions" header of Members is `headerHidden`. The "Actions" header of Dead letters is visible.
- No column uses `rowHeader`. The tests select `cell` and `td`, and the HTML has no row header today.

### 5. Names [Call]

`labelledBy` the card title is not possible: `SectionCard` does not give its title id, and `UI` does not
change. So each table uses `label` with the text of its card title. This is the "All organizations"
pattern of `P/orgs/page.tsx`.

| # | `label` | Pager name (server) or browser pages name |
|---|---|---|
| 1 | "Parked events" (required by the type; the caption is the accessible name) | "Dead-letter pages" |
| 2 | "Entries" | "Audit pages" |
| 3 | "User directory" | "User pages" |
| 4 | "Members" | "Member pages" |
| 5 | "Teams" | "Team pages" |
| 6 | "Projects" | "Project pages" |
| 7 | "System roles" | "System roles pages" |
| 8 | "Who has this role" | none |
| 9 | "External identities" | "External identities pages" |
| 10 | "Memberships" | "Memberships pages" |

- The dead-letter `caption` keeps its text and stays visible. The layer uses the class names of today.
- **The name clash of SMA-1133.** With `labelledBy`, the browser pages `<nav>` has the same name as the
  table. With `label`, the layer adds " pages". A server pager has its own `label`. So no table of this
  work has the clash.
- A table and its card region now have the same name, but different roles. No test selects by the name
  only.

### 6. Pager

A new file `C/table-pager.ts` replaces `C/pager-footer.tsx` **[Call]**:

```ts
/** The pager value of a server table, or `null` when there is no link. */
export function tablePager(props: PagerProps): PagerProps | null;
```

- The name is the name of the same helper in the agents console (`tablePager` in `list-pager.tsx`).
- The callers are tables 1 to 6 and `P/orgs/page.tsx`. The orgs page has the same rule inline today.
- `offsetPagerHrefs` does not change. It gives the two hrefs, and `tablePager({ label, ...hrefs })` makes
  the pager. The issue text says that it changes, but no change is necessary.
- `pager-footer.tsx` has no user left, so the work deletes it.
- The two hand-made `<nav>` elements go away. `Pager` has the same class names, `aria-label` and link
  texts. Audit, Users and Dead letters pass `previousLabel: 'First page'`.
- The hrefs do not change. The dead-letter hrefs keep the canonical filter (`kept`).
- No caller sets `prefetch`, so the links keep the default of `ZoneLink`, as today.
- The e2e locator `getByRole('navigation', { name: 'Dead-letter pages' })` (row R20) still matches.

### 7. Empty states

Each page always renders `DataTable` and gives today's title in `empty`, with heading level 3.

| # | `empty.title` | When "No more rows." shows in its place |
|---|---|---|
| 1 | "No dead letters" | a page with a cursor and no rows, for example after the last row of page 2 goes away |
| 2 | "No audit entries" | a page with a cursor and no rows |
| 3 | "No users found" | a page with a cursor and no rows |
| 4 | "No members" if `total` is 0, else "No member matches" | an offset above 0 and no rows |
| 5 | "No teams yet" | an offset above 0 and no rows (today: a table with only a header) |
| 6 | "No projects yet" | the same as Teams |
| 7 | "No roles", only if the list is not truncated | never |
| 8 | "Nobody has this role" | never |
| 9 | "No external identity. This person cannot sign in." | never |
| 10 | "No memberships" | never |

- A truncated roles list with no role gets no `empty` prop. The layer then renders nothing, and the notice
  about 1000 policies stays, as today.
- The notices stay in the pages: the two "The list shows the first …" texts, "Organization names are not
  available." and the notices of the Members page.
- `SectionError`, `PageError`, the degraded views and "Not available" do not change.

### 8. The members table

Structure: `RoleSaveFailures` > `RemoveMemberDialog` > `DataTable`. The two outer components do not change
and stay always mounted. The cells read their React contexts, because `DataTable` is a normal child.

- `context` is `{ node, rolesKnown, editRoles: editRolesAction }`. `members-view.tsx` is a server component
  and passes the action. The definition imports no action.
- `columnVisible = (id, { rolesKnown }) => id !== 'role' || rolesKnown`. The ids of the other columns do not
  change when Role goes away. When the roles are not known, the loader gives no grants, so `roleKeys` is empty.
- The "Actions" cell returns `null` if `menu` is `null`. If not, it returns
  `<MemberRowActions row={menu} node editRoles />`. The `key` on `MemberRowActions` is no longer necessary,
  because the row has the key `principalPrn`.

**The state of `MemberRowActions` across a refresh.** The open dialog, `opening` and the trigger ref must
stay when a refresh gives new rows. From the code this holds **[Fact]**:

1. `body.tsx` gives each row the key from `rowId`, which is `principalPrn`, as today.
2. Each cell has the key `cell.id`, which the library makes from the row id and the column id.
3. The cell content is `<FlexRender cell={cell} />`. `FlexRender` calls `React.createElement` with the cell
   function of the column as the component type.
4. `define.ts` makes that function one time, at module scope. So its identity is the same in each render,
   and React keeps the component and its children.

The unit tests of the failed role save, and one new test, prove this in jsdom (section 12). If a test shows
that the state goes away, the builder stops and reports. The layer would then need a change.

### 9. The dead-letters table

- `rowId` is `id`. `rowProps` gives `data-testid="dead-letter-row"` and `data-id`.
- `detail` returns the `<details>` element of today: the summary, the `<dl>`, and the two `<pre>` elements
  with their test ids. The layer renders it in a second `<tr>` with a cell over all columns.
- **`<details>` across a refresh.** Today the key `row.id` keeps the open state. With the layer, the
  `<tbody>` of the record has the key `row.id`, so the open state stays too. This is not a change.
- The payload and the last error stay text in a `<pre>`. React escapes them.
- **The frame.** `DeadLetterRowControls` reads `RunnerContext` of `DeadLettersFrame`. The context goes
  through `DataTable`. After a discard, the frame searches the first `[role="region"]` in its children and
  focuses its `h2`. The layer adds no element with the role `region`, so it finds the same `SectionCard`.
- The layer's `detail` is sufficient as it is **[Given]**.

### 10. Changes that a user sees

1. **Pager position.** The pager of tables 1 to 6 is directly below the table, inside the card content. It
   is no longer in the card footer.
2. **"No more rows."** This text replaces the empty state, or the table with only a header, in the cases of
   section 7. The heading of the empty state is then absent.
3. **Roles, when the list is cut.** The table loses its sort and its filter. Today it keeps them on a
   partial list. The layer refuses this, because the result can be wrong.
4. **Roles, the filter.** The count text is "3 of 18 match", not "3 of 18 shown". With no match, the text
   "Nothing matches this filter." shows, not a table with only a header. An input can now match across the
   label, the key and the description, joined with a space.
5. **Roles, the sort.** A role with an empty description is last in both directions. Today it is first in
   the ascending direction.
6. **New controls.** Roles gets a "Group by" select. Holders, Identities and Memberships get sort buttons
   in their headers, and a filter with more than 10 rows. Memberships gets a "Group by" select.
7. **Memberships, pages.** A list with more than 50 rows shows pages of 50 rows. Today all rows, up to
   1000, show at the same time. The text search of the browser then finds only the rows of the page.
8. **Accessible names.** Tables 2 to 10 get a name. Today they have none. Table 1 keeps its caption name.
9. **Dead letters, the HTML.** Each record has its own `<tbody>`. With two or more records, the last record
   also gets a line below it. Today the last row has no line.
10. **Page weight.** About +21 kB gzip for each page that gets its first `DataTable` (measured in
    SMA-1133). These are the pages of tables 1, 2, 3, 5 and 6, the roles page, the role page and the user
    page. The Members pages and the orgs page already load this code.

### 11. Data that goes to the browser

- The rows replace the serialized element tree of today, because the old primitives are client components.
  The shown data is in the payload and in the HTML today.
- Two row fields are not shown as text, and both are in the payload today: the row ids (React keys) and
  `menu`. Today the full `MemberRowView` goes to the browser only for a row with a menu. This stays.
- `key` of a role is in the payload today and in the link.
- The roles page sends less: the policy text and the action lists go away.
- `editRolesAction` goes to the client today, as a prop of each row. It goes one time in `context` now.

### 12. Tests

**Existing files that change.** All paths are in `T`.

| File | Change and reason |
|---|---|
| `list-pages.test.tsx` | The two "footer holds the Next link" tests assert a `<nav>` after the table and no card footer. The orgs test is the pattern. The "single page has no footer" cases also assert that the card has no navigation. If not, they would pass for nothing |
| `node-pages.test.tsx` | "puts the pager into the card footer" asserts the pager name, no card footer, and a pager after the table. "no card footer for a short list" keeps the assertion that the pager name is absent |
| `members-view.test.tsx` | `puts_the_add_button_in_the_card_header` reads Next from the footer. It reads it from the navigation "Member pages", and asserts no footer. All other tests stay unchanged |
| `dead-letters-page.test.ts` | It walks the element tree and does not render `DeadLetterTable`. The hrefs and the label come from the `pager` prop of `DeadLetterTable`. The empty page has one `DeadLetterTable` with no rows and `pager: null`. `list-pages.test.tsx` already renders the title "No dead letters" |
| `dead-letters-frame.test.tsx`, `bulk-replay-form.test.tsx` | Each `<DeadLetterTable>` gets `pager={null}`, because the prop is required. No assertion changes |
| `audit-page-dates.test.ts` | It walks for `DateTime` elements, which are now in the definition. It renders the page to HTML and asserts the `datetime` and the text of the one `<time>`. This is stronger |
| `roles-table.test.tsx` | It renders `DataTable` with `rolesTable` and rows from `toRoleTableRow`. The assertions stay |
| `roles-pages.test.tsx`, `user-detail-page.test.tsx` | No assertion changes. The header texts, the cell texts, the `row` counts and the axe tests must pass as they are |
| `e2e-rows.test.ts` | The new row R32: the list length, the comment and the title. `IAM/README.md` names `R1`–`R32` |

The integration tests call loaders and commands only. They do not change. `member-row-actions.test.tsx`
renders the menu directly and does not change. The e2e and cluster specs do not change: they select by row
text, test id, region and navigation name.

**New unit tests.**

- `tablePager`: `null` with no href, and the same props with one href.
- Payload: the row has exactly the fields of section 2, for each of the 10 tables. The pattern is "the page
  passes only the fields of the view type" in `list-pages.test.tsx`. The members test has one row with a
  menu and one with none. The second row must hold no grant id and no membership id.
- Roles payload: the streamed HTML and the props hold no `permit(` text. Negative control: with `source` in
  the row, the test fails.
- Name: each table has the accessible name of section 5. The dead-letter table has its caption as its name.
- "No more rows." for one cursor page (dead letters) and one offset page (members, with a search text).
- Roles, cut list: no sort button, no filter, no group select, and the notice shows. A cut list with no role
  shows no "No roles" heading (this test exists).
- Roles: an empty description is last in both directions. A filter with no match shows the layer text.
- Holders: at 50 rows there are no controls and no browser pages. A sort by Name uses "Service account".
- Memberships: 51 rows give two pages with the name "Memberships pages". A group shows its count. A cut list
  has no controls.
- Members: the Edit roles dialog is open, a refresh gives new row objects, and the dialog stays open with the
  selection of the user. Negative control: a `rowId` that changes with each render makes the test fail.
- Dead letters: an open `<details>` stays open after a refresh that removes a different row. Negative control:
  the same change of `rowId`.
- Dead letters: after a discard inside a `SectionCard`, the focus is on the `h2` of the card. Today's test
  covers only the case with no card.

**New e2e test, R32.** The file is `IAM/tests/e2e/tables.spec.ts`. The title starts with `R32:`.

- It records each `pageerror` and each `console` message of the type `error`, as R6 does.
- It opens the page of each of the 10 tables with `page.goto` and waits for hydration. It expects the table by
  its accessible name and one known cell. At the end, the list of errors is empty.
- The user page holds tables 9 and 10, so there are 9 page loads.
- The world needs `DEAD_LETTERS_DESCRIPTOR` and two overrides. `users.searchUsers` gives one user.
  `authz.listRoleGrants` gives one `platform_admin` grant at Root for the holders page. It keeps the answers of
  the default world for each other request.
- **Negative control.** A cell that renders `typeof window` text makes the server and the browser differ. The
  builder adds it to one definition, sees R32 fail, and removes it. The builder does this for one server table
  and one complete table. The control is not committed.
- If a page logs an error that this work did not cause, the builder reports it. The builder does not add a
  filter for the message without a review.

**Gates.** `iam-console-ts:test`, `:typecheck`, `:build` and `:test-e2e`, and `ts:lint` and `ts:fmt`.
`gateway-console-ts:test-e2e` also runs, because an edit of `IAM` selects it. It needs Docker.

## Known points of SMA-1133

| Point of the issue | This work | Reason |
|---|---|---|
| The members table starts directly below the invites table with no heading | leaves it | The table gets the name "Members" for assistive technology. A visible heading is a layout change |
| At 420 px the invites table scrolls sideways and has tall rows | leaves it | It is not a table of this work |
| At 1280 px the role badge wraps and the two row buttons stack | leaves it | The same reason |
| "Make new link" moves a row to a different group, and the focus goes to the group heading | leaves it | Only the invites table. No table of this work has a grouping and a row action |
| With `labelledBy`, the pages have the name of the table | avoids it for the 10 tables | They use `label`. The invites table keeps `labelledBy`, and has the clash only with more than 50 invites |
| About 21 kB gzip for each page with a table | accepts it | It is the cost of the layer (section 10) |
| `keeps_the_message_when_the_removal_fails` failed one time | leaves it | The cause is unknown. The builder runs this file 20 times after the change and reports each failure |

## Blocked on the layer

Nothing. No table needs a new option of the layer.

## Costs and risks

- **State in a cell.** The members table depends on stable keys and a stable cell function (section 8). The
  new test is the control for a later change of the layer.
- **No guard for action imports.** `IAM` has no test that refuses a Server Action in a client module. Next
  gives no error for such an import, and the image parity check would fail later. The review checks the 10
  files by hand. A copy of the test of the agents console is not in this work **[Call]**.
- **Large lists.** Memberships can have 1000 rows. All are in the payload, as today. The table renders 50, or
  all of them in a grouping. A cut list has no grouping.
- **Merge order.** SMA-1138 removes the old tools after this work. If this work is late, SMA-1138 cannot
  remove them.

## Rollout

One pull request. A possible order of the tasks:

1. `tablePager`, with `P/orgs/page.tsx` as its first user. `pager-footer.tsx` stays until task 5.
2. The simple server tables: Audit, Teams, Projects, Users.
3. The complete tables: Roles, Holders, Identities, Memberships.
4. Dead letters.
5. Members, last, because it has the most state. Then delete `pager-footer.tsx`.
6. R32, the README text, and the search for old imports.

Tasks 2, 3 and 4 are independent of each other after task 1.

`IAM/README.md` changes in two places. The rule "A table is in a `SectionCard`" also says that a table is a
`DataTable` with a definition file. The e2e row range becomes `R1`–`R32`.

## Done when

- No file in `IAM` imports the `Table` primitives, `SortableTableHead`, `TableFilter` or `useTableView` of
  `@paigasus/ui`.
- `C/pager-footer.tsx` and the two hand-made `<nav>` pagers are gone.
- The gates of section 12 pass.
- R32 passes against a production build, and its negative control failed one time for each kind of mode.
- `git diff` against `main` shows changes only in `ts/apps/iam-console/**` and `docs/**`.

## Left to the builder

- Where each row builder lives: in the page, or in a server module next to it.
- The ids of the columns, except `role` in the members table.
- The files of the new unit tests.
- How R32 makes its two overrides. A new export of `tests/e2e/support/world.ts` is permitted.

## Open questions for the user

None.
