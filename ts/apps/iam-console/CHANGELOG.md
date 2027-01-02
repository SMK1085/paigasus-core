# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. The version source is the `version` field of this app's
`package.json`. release-plz does not process this app (SMA-688, spec D1).

## [0.17.0] - 2027-01-02

### Added

- The name "Usage export resealer" and the scope "Platform" of the new role `usage_export_resealer` (SMA-1179, #860).

### Upgrade notes

- No setting must change. IAM 0.18.0 or later has the role.

## [0.16.0] - 2026-12-31

### Added

- The pages `/policies` and `/policies/detail` with the entry "Policies" in the side menu (SMA-1119, #827). They show
  the custom and the system Cedar policies and their text. They are read-only, and only a caller with the right to list
  policies at Root can open them. They need the IAM capability `iam.authz.cedar`.
- A character that hides text shows as its code in a policy, for example `U+202E` (#827).
- The badge "Not known to this console" on a system policy that this version does not know (#827).

### Changed

- The page of a role links to the policies (#827).

## [0.15.0] - 2026-12-31

### Added

- The page `/users/[user]` (SMA-1118, #805). It shows the profile, the external identities, the roles and the
  memberships of one person. It is read-only, and only a caller who can search all users can open it, for example a
  `platform_admin`. The Users table links to it. A member list links to it for such a caller.
- "Group by" in the tables of the invited people (#806), the roles and the memberships of a person (#823).
- The tables of the role holders, the external identities and the memberships can sort. A filter shows above 10 rows
  (#823).

### Changed

- All tables use one shared table (SMA-1133, #806; SMA-1137, #823). The pager is directly below the table. A page
  after the end of a list shows "No more rows." The invited people have pages of 50 rows. A list of roles that is not
  complete has no sort and no filter.
- A person with no display name shows with the email address in the whole console (#805).
- The page of the role `agent_user` says where a role at one agent shows (SMA-1073, #820).
- Dependency updates, with radix-ui 1.10.1 (#809).

### Fixed

- The bulk replay dialog closes when the replay ends, and the focus goes back to its button (SMA-1112, #803).
- A confirm dialog that is taller than the screen scrolls (#818).

## [0.14.0] - 2026-12-30

### Added

- The pages `/roles` and `/roles/[role]` with the entry "Roles" in the side menu (SMA-1117, #794). They show the system
  roles, where you can grant each role and its actions. For a role that exists only at Root, the page also shows who has
  it. The pages are read-only. They need the action `ListPolicies` at Root and the capability `iam.authz.cedar`.
- A label for the role `agent_credential_resealer` (#788).
- The table of invited people can sort (SMA-1112, #781).

### Changed

- Buttons, dates, confirm dialogs and error pages have one form in the three consoles (SMA-1112, #781). Each date shows in
  UTC, for example `29 Dec 2026, 15:24 UTC`. Each destructive action asks for a confirmation in a dialog that names the
  object. A short message shows after a change that closes its form or dialog. The pages have their own tab titles.
- The console has its own 404 page (SMA-1111, #778).

### Fixed

- The controls of a dialog work as soon as the dialog shows a refusal (SMA-1112, #789, #795).
- A page does not show a healthy service as "not answering" when a discovery record expires during a probe (SMA-1126,
  #790).
- A breadcrumb does not load its page before a click, and a name from a user in a breadcrumb cannot change the order of
  the text around it (SMA-1109, #775).

## [0.13.0] - 2026-12-29

Deploy IAM 0.13.0 before this version. An older IAM refuses the two new organization roles.

### Added

- The roles "Agent user" and "External agent registrar" in the role list of an organization (SMA-1073, #757;
  SMA-1039, #754). The console cannot grant a role at one agent yet.
- Labels for the roles `agent_gateway` and `model_credential_resealer` (#754, #746).

### Changed

- The organization, team and project pages have tabs and count cards (SMA-1097, #751). A tab shows only when the
  user has the permission for its page. The page "General" has the name "Settings", and its path does not change.
- "Create team" and "Create project" open in a dialog. The lists are in cards.

## [0.12.0] - 2026-12-27

### Added

- The optional variable `PAIGASUS_IAM_GRPC_CA_PATH` (SMA-972, #731): an absolute path to a PEM file with the
  CA of the IAM gRPC certificate. The console trusts only this CA for the connection to IAM. Without the
  variable, nothing changes. A console that cannot use the file stays NotReady. See
  `docs/ops/RUNBOOK-chart.md` section 13.

## [0.11.2] - 2026-12-27

### Fixed

- A click immediately after a dialog closes does not open the dialog again behind the old content. The
  overlay and the content of a dialog now close in the same time (#728).

## [0.11.1] - 2026-12-25

### Changed

- Dependency updates only, with Next 16.5.3 and a new distroless Node.js base image (#682, #702).

## [0.11.0] - 2026-12-23

Deploy IAM 0.9.0 before this version. The member picker describes the lookup of IAM 0.9.0.

### Security

- The login redirect of the invite page does not put the invite token in the login URL (SMA-974, #703).
  The proxy keeps the return target in the cookie `__Host-pgs_rt` for 30 seconds. The "Try again" link
  of a 503 page of the login callback still holds the target in its query.

### Changed

- **Behaviour change.** The member picker finds a user by exact email only when the user is in the
  organization of the node (SMA-974). For any other email, the not-found text now begins
  `No user in this organization has this email`. In the dialog with `Invite by email`, the text also
  says to use `Invite by email` for a person outside the organization.

## [0.10.0] - 2026-12-22

### Added

- The Members page has an `Invite` button (SMA-974). The dialog asks for an email and a role. IAM makes a
  link, and the dialog shows the link with a `Copy` button. The link works one time. The console shows the
  link only once, and only `Done` closes the link view. Paigasus sends no email, so the admin sends the link.
- The `Invited` list shows the state of the link of each invite, for example `Made today`. An admin makes a
  new link with `Make new link`. The new link ends the old link.
- A new accept page at `/iam/invite/<token>`. The invited person logs in, reads who invited them, and selects
  `Accept`. The page shows a clear text for a link that is wrong, used, cancelled or expired. It also shows a
  text when the invite is for another email, with a `Log out` button. The page sends no referrer and is not
  cached.
- The `Your organizations` page shows a hint when the list is empty: "If you got an invite link, open it
  again."

### Changed

- `Edit roles` replaces `Change role` in the member list (SMA-1001, #693). The dialog has a multi-select with
  a search field. A save grants and revokes only the difference to the roles that the dialog showed, and it
  revokes the admin role last. A save that stops after a write shows as partial. The role cell shows at most
  two roles and then the number of the other roles.
- The invite moved from `Add a member` to the `Invite` button. `Add a member` adds an existing user only.
- The invite controls and the accept page need an IAM with the capability `iam.invitation.links` (IAM 0.8.0).
  Upgrade IAM before the console. An older IAM shows no `Invite` button, and the accept page says that invites
  are not available.

## [0.9.0] - 2026-12-20

### Added

- The console remembers the last organization in the cookie `__Host-pgs_org`. A switch to the AI
  Gateway or the Agents console opens the same organization. The cookie is a preference only and
  never an access check (SMA-975, #670).
- The tool grant panel shows who saved the grant: "You", or the display name of the user. If IAM
  does not give a name within 2 s, the panel shows the PRN (SMA-917, #667).

### Changed

- The breadcrumb is smaller and has less space above and below it. Cards and settings lists have
  their own surface colour: dark grey in dark mode, off-white in light mode (SMA-975, #670).

## [0.8.0] - 2026-12-19

### Added

- The console switcher shows the Agents console, and links to its overview. A deployment with no `agents` zone in the zone map shows the same entries as before (SMA-799).
- "Add a member" can invite a person by email (SMA-930). When the exact-email lookup finds no user,
  the dialog offers `Invite <email>` with the role menu. The person gets access at the first login.
  The Members page lists the invites in an "Invited" section, where an admin can cancel them.
  The invite controls need an IAM with the capability `iam.invitations`.
- A `Tools` page for each team and each project, with a `Tools` row in the overview (SMA-917,
  #660). An admin restricts the tools of the team or project to a list, or goes back to
  `Inherit all`. The list shows only the tools that the level above allows. The page marks a
  stored tool that a level above blocks, and a tool that is not in the catalog. A notice shows
  when the gateway does not enforce tool policies. The row shows only with the capability
  `iam.tool.policies` and the right `ReadToolGrants`. The page needs IAM 0.7.0. An older IAM
  answers the tool grant calls with an error.
- Messages for the tool grant errors, for example when another admin saved first (SMA-917, #660).
  The page then shows the current tools.

### Changed

- The console refuses every request with the header `paigasus-agent-egress`: 403 on every path,
  and no session is available to such a request. The agent egress proxy sets this header. So an
  agent cannot sign in or use a human session through that proxy (SMA-954, #654).

## [0.7.2] - 2026-12-15

### Fixed

- The organization switcher no longer lists an archived organization. The organization cards
  still show it with its status badge, so you can open it and restore it (SMA-941, #641).

## [0.7.1] - 2026-12-14

### Fixed

- An archived organization, team or project has a status badge on the organization cards. Before,
  it looked the same as an active one (SMA-941, #639).
- The create form fills the `Add organization` dialog, so the spacing is even on all sides
  (SMA-941, #639).

## [0.7.0] - 2026-12-14

### Changed

- The Organizations page shows each of your organizations as a card. The card links to the
  organization and lists the teams and projects where you have access (SMA-941, #626).
- `All organizations` is in one card. Its header has an `Add organization` button, which opens a
  dialog with the create form. The dialog closes when the create succeeds (SMA-941, #626).

## [0.6.0] - 2026-12-13

### Added

- A Members page for each organization, team and project. It shows the name, the email and the
  role badges of each principal. It has a search box and a role filter (SMA-931, #623).
- `Add a member` gives a role. `Member` is the default. Each row has `Change role` and `Remove`.
  The console blocks a change that leaves a node with no admin (SMA-931, #623).
- `Remove` revokes every role that the principal holds at the node, `agent_admin`, `gateway_user` and
  `mcp_user` included. Then it removes the membership. When you remove your own membership, the
  console removes the membership first and then revokes the roles (SMA-931, #623).
- `Add a member` gives the role only when IAM has the `iam.authz.cedar` capability and you may give
  roles. Without the capability, the dialog has no role menu and the console adds the membership
  only (SMA-931, #623).
- A form shows `This is the only admin here. Give the admin role to someone else first.` when IAM
  refuses to revoke the last admin of a node (SMA-932, #620).

### Changed

- The organization, team and project pages are short overviews. They link to General, Members
  and Teams or Projects (SMA-931, #623).
- The old `offset` and `moffset` parameters of these pages do nothing now (SMA-931, #623).
- The console needs IAM 0.6.0, because it calls `BatchGetUsers` (SMA-931, #623).

## [0.5.0] - 2026-12-12

### Added

- A Users page for Root users, with a nav entry. It searches users by a part of the email or the
  display name and pages with a cursor (SMA-928, #608).
- A user picker in the Add member form. It replaces the free PRN field. It searches users and
  finds one user by exact email. The `Enter a PRN` toggle stays for service accounts. The form
  still posts `principalPrn` (SMA-928, #608).

### Changed

- The pager moves into `@paigasus/ui`. It takes finished hrefs and serves offset and cursor
  paging. Both consoles use it (SMA-928, #608).

### Fixed

- The user picker offers `Find <email>` for a valid email unless a result has that email. It
  ignores a late lookup answer after a new search text, a selection or a mode change, so the form
  cannot submit the wrong user (SMA-928, #608).
- The user picker keeps the text that you type, also after a lookup finds no user. Choosing a user
  stops a pending search. `Add member` stays disabled until you choose a user (SMA-928, #608).

## [0.4.0] - 2026-12-04

### Fixed

- The build and test tasks of the console no longer run at the same time as the `next-env.d.ts`
  drift check of the repository. This is a change of the build order only. The console has no
  other change in this version (SMA-841).

## [0.3.0] - 2026-11-20

### Added

- The header shows the Paigasus logo, then the product name. Each console serves a
  `favicon.ico`, also for a visitor who is not signed in (SMA-773).
- The navigation is a collapsible sidebar beside the page. It lists the pages of this console
  only, in groups named Directory and Administration. A "Navigation" button collapses it at any
  width. It starts open from 768 px and collapsed on a narrow screen (SMA-783).
- The brand is a console switcher. A click opens a menu with the other consoles (SMA-783).
- The user menu button and the organization switcher show initials. The full names stay in the
  accessible names (SMA-783).

### Changed

- The dialog footer is one right-aligned row at every width. The focus ring has a contrast of 3.6:1
  in the light theme. The destructive text has a contrast of 6.1:1 in the dark theme (SMA-783).
- The error page for a quota refusal shows "Usage limit reached". Its text tells the user that the
  organization used its token budget for the period (SMA-677).

## [0.2.0] - 2026-09-27

### Added

- A readiness route, `GET /iam/readyz`. It answers 503 `{"status":"unready"}` until the auth
  runtime is built and one OIDC discovery succeeded. After that it answers 200
  `{"status":"ready"}` for the life of the process. It never waits for discovery. The proxy lets
  it through with no session cookie. The Helm chart's readiness probe uses it (SMA-705).
- Two log events. `oidc.discovery_failed` has the stage `readiness` for a discovery that the
  route started. `readiness.runtime_failed` holds only the name of the error that stopped the
  runtime build (SMA-705).

## [0.1.0] - 2026-09-26

### Added

- The first released container image: `ghcr.io/smk1085/paigasus-iam-console` and
  `docker.io/smaschek/paigasus-iam-console` (SMA-688).
