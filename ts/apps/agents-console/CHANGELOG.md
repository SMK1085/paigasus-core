# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. The version source is the `version` field of this app's
`package.json`. release-plz does not process this app (SMA-688, spec D1).

## [0.14.0] - 2027-01-02

### Added

- The framework of each external agent (SMA-1054, #865). The list has the column "Framework" with the value and its source:
  "detected" with the confidence, or "set by an admin". An agent with no known framework shows `unknown`.
- The card "Framework" on the page of an agent, with the detected value, its evidence and the earlier detected values. The
  detected value is a hint from signals of the agent. It is not verified.
- A person with the right `ManageExternalAgents` can set a framework by hand and can clear it. The value that a person set
  is the shown value.

### Upgrade notes

- No setting must change. Update the agent host to 0.14.0 first. With an older agent host, each agent shows `unknown`, with no
  card.
- Only gateway 0.18.0 or later detects the framework.

## [0.13.0] - 2027-01-02

### Added

- One status for each external agent: "Reachable", "Not reachable", "Not authorized" or "Not checked" (SMA-1047, #852). It
  comes from the last health probe of the gateway and from the last call.
- The list of the external agents has the column "Last check". The page of an agent also shows the cause, the last success
  and the credential result.

### Changed

- The column and the row "Health" have the name "Status".

### Upgrade notes

- No setting must change. The status needs agent host 0.13.0 and gateway 0.17.0. With an older version of one of them, an
  agent with no earlier result stays "Not checked".
- An old probe result stays when no gateway probes the agent. Read the status with the time of the last check. A call can
  still change the status.

## [0.12.0] - 2026-12-31

The credential of an external agent needs agent host 0.12.0 with the public key of the gateway (capability
`agents.external.credential`), and gateway 0.13.0. The access card needs IAM 0.13.0 with the capability
`iam.authz.cedar`. All other pages work with the older versions.

### Added

- The credential of an external agent (SMA-1045, #818). A person with `ManageExternalAgents` can set, replace and
  remove it on the page of the agent, and can give one at the registration. A new URL asks what happens to the stored
  credential. The console never shows the value. Without the capability, the console shows no credential field, and
  **Remove credential** stays.
- The card "Who can call this agent" (SMA-1073, #820). It lists the people and the service accounts with the role
  `agent_user` at the agent or at the organization. An administrator of the organization can give the role at this
  agent and remove it. **To give access, IAM needs the setting `authz.agent_grants_enabled`, which is off by
  default.** When it is off, the dialog says that nothing is changed. The list and **Remove** work without the
  setting.
- The page "Call" has its own text for `agent-credential-unavailable` (#818).
- The memory files can be sorted by size (#806).

### Changed

- All tables use one shared table (SMA-1133, #806; SMA-1136, #816). The pager is directly below the table. A page
  after the end of a list shows "No more rows." The memory files have pages of 50 rows.
- Dependency updates, with radix-ui 1.10.1 (#809).

### Fixed

- The controls of a form or a dialog work as soon as it shows a refusal (SMA-1114, #803).
- "Enable" sends the version of the agent from the time when the dialog opened. The host then refuses to enable a
  state that the person did not see (#821).
- A confirm dialog that is taller than the screen scrolls (#818).

## [0.11.0] - 2026-12-30

The pages for external agents need agent host 0.11.0 (capability `agents.external`). The page "Call" also needs gateway
0.12.0 with `[agents]` on. With an older gateway, or with `[agents]` off, a call gives the text "The gateway has no route
for external agents." All other pages work.

### Added

- Pages for external agents: register, list, open, edit, enable, disable and archive (SMA-1041, #761).
- The page "Call" for an external agent (SMA-1069, #765; SMA-1127, #797). A person sends a text to the agent through the
  gateway and sees the answer while it arrives. The conversation is only in the memory of the tab. The person needs the
  role `agent_user` for the call, and `ReadAgents` or `ManageExternalAgents` to open the page.
- The memory files can be filtered and sorted (SMA-1114, #783).

### Changed

- Buttons, dates, confirm dialogs and error pages have one form in the three consoles (SMA-1114, #783). Each date shows in
  UTC, for example `29 Dec 2026, 15:24 UTC`. Each destructive action asks for a confirmation in a dialog that names the
  object. A short message shows after a change that closes its form or dialog. The pages have their own tab titles.
- The console has its own 404 page (SMA-1111, #778).
- The chart sets a request timeout of 10 minutes on the HTTPRoute of the agents zone, because the page "Call" streams its
  answer. If you keep your own route, set a long timeout for `/agents`. See `docs/ops/RUNBOOK-chart.md` section 12.

### Fixed

- A page does not show a healthy service as "not answering" when a discovery record expires during a probe (SMA-1126,
  #790).
- A breadcrumb does not load its page before a click, and a name from a user in a breadcrumb cannot change the order of
  the text around it (SMA-1109, #775).

## [0.10.0] - 2026-12-29

### Added

- A side menu for the selected organization: Overview, Agents, Inboxes and Approvals (SMA-1096, #752).
- The pages `/orgs/[org]/agents` and `/orgs/[org]/inboxes`. The agents table and "Create agent" are on the first
  page. The second page shows all inboxes, with a filter.
- The optional variable `PAIGASUS_AGENTS_GRPC_CA_PATH` (SMA-1064, #758): an absolute path to a PEM file with the CA
  of the agent host gRPC certificate. The console trusts only this CA for the connection to the agent host. Without
  the variable, nothing changes. A console that cannot use the file stays NotReady. See
  `docs/ops/RUNBOOK-chart.md` section 14.

### Changed

- The organization page is an overview with count cards and the inboxes that need attention. When the agent list
  fails, this page still opens, and the full error is on the Agents page.

## [0.9.0] - 2026-12-27

### Added

- The optional variable `PAIGASUS_IAM_GRPC_CA_PATH` (SMA-972, #731): an absolute path to a PEM file with the
  CA of the IAM gRPC certificate. The console trusts only this CA for the connection to IAM. Without the
  variable, nothing changes. A console that cannot use the file stays NotReady. See
  `docs/ops/RUNBOOK-chart.md` section 13.

## [0.8.2] - 2026-12-27

### Changed

- The refusal text for a model that supports only the Responses API now asks for an update of the agent
  host. The agent host 0.10.0 accepts such a model (SMA-1033, #729).

## [0.8.1] - 2026-12-27

### Fixed

- A click immediately after a dialog closes does not open the dialog again behind the old content. The
  overlay and the content of a dialog now close in the same time (#728).

## [0.8.0] - 2026-12-25

### Added

- Create agent explains a refusal of a model that supports only the Responses API (SMA-996, #720). The
  error shows at the Model field, and the focus moves there. Agent host 0.9.0 sends this refusal and
  offers the OpenAI-family models.

### Changed

- The Model field keeps its choice while a create runs (#720).
- Dependency updates, with Next 16.5.3 and a new distroless Node.js base image (#682, #702).

## [0.7.0] - 2026-12-22

### Added

- The agent setup (SMA-1001, #693). The link **Create agent** is in the Agents section of the
  organization page. The form offers the models, the tools and the permitted egress domains that
  the agent host gives with `GetAgentOptions`. The link needs the capability `agents.authoring` of
  the host and the permission `ManageAgents`. The role Agent admin is required to create an agent.
  The button **Bind inbox** on the agent page binds an inbox to you or to a service account.
- Create agent offers the four timer tools when the host has the capability `agents.timers` (#697).
  A text says which timer tools belong together. A wrong set gives an error at the Tools field. A
  taken name gives an error at the Name field, and the form keeps the name while a create runs.
- The Timers tab of an inbox (SMA-963). The owner of the inbox and an admin list the live timers and
  the failed timers of the agent. They pause, resume and cancel a timer. The tab needs the
  capability `agents.timers` of the agent host. Without it, the tab is absent, and `?tab=timers`
  shows Events. The tab order is Events, Runs, Approvals, Timers and Memory.
- An admin of a person's inbox sees "Only the owner can see this" in place of the note and the
  failure text of a timer. The page drops both fields for an admin, also when the host sends them.
- A timer of an archived agent has no button, and the page says that the agent is archived.
- A change that finds the timer not live (`timer-not-active`) or not found reloads the list with the
  same filter and page, and shows a notice. A cancel needs a confirmation.
- The Timers panel keeps its rows and notices when an older answer arrives after a newer change
  (#699). A failed reload shows its notice with the action `Load the list`.
- A dialog keeps a margin on a narrow screen (#697).

## [0.6.0] - 2026-12-21

### Changed

- The event page and the replay progress show the link to the approvals only to an owner who can
  decide. The agent host says this in the new field `caller_can_approve` of `GetOperatedInbox`: the
  token must come from an approver client. An agent host that does not set the field keeps the
  link. A direct visit to the approvals tab still explains why the owner cannot decide.
- The replay progress tries a lost read again after 3, 6 and 12 seconds. It retries only for the
  codes Unavailable, DeadlineExceeded and ResourceExhausted, or the reason `store-unavailable`
  (#675). Before, one network error stopped the progress.
- The decision form moves the focus to its result only when the focus is lost. The page hides the
  state row of a request that a form can decide (#675).
- The unchanged notice of the memory editor names the text that the user sent (#675).
- The agent detail page checks the agent PRN of the answer. An answer that names another agent is
  not found (#675).
- The hook `useHydrated` comes from `@paigasus/ui`. The three consoles no longer keep a copy (#675).

## [0.5.0] - 2026-12-20

### Added

- The operator pages (SMA-799): the page of one inbox with the tabs Events, Runs and Approvals, the
  page of one event with the replay of a dead event, and the queue of pending approvals of an
  organization. The owner approves or denies a call. An admin sees the row and never the prompt.
- The Memory tab of an inbox (SMA-799). The owner lists, opens, creates, edits and deletes the
  memory files of the agent. An admin (the role `agent_admin`) sees paths and sizes only. An admin
  of a service-account inbox has the rights of the owner. A save that finds a newer file keeps the
  text of the user and offers "Keep my text" or "Use the newer text". The tab needs the capability
  `agents.memory` of the agent host, so it is absent for a host with `s3` memory or for an older
  host. The editor shows a file with a CR character, or over 131,072 bytes, as view only. A tab
  switch loses a text that is not saved.
- The console remembers the last organization in the cookie `__Host-pgs_org`, so a switch from
  another console opens the same organization (SMA-975, #670).

### Changed

- The breadcrumb is smaller, and cards have their own surface colour (SMA-975, #670).

### Fixed

- Two builds of one commit give the same chunk names. The client components get the Server
  Actions as props and no longer import them. Before, the staged-tree parity check of the image
  failed (SMA-976, #672).

## [0.4.0] - 2026-12-18

### Added

- The agents console zone at `/agents`: sign-in, the console shell, and an overview with the state
  of the agent host and your organizations (SMA-799).
- The agent list of an organization, and a page for one agent with its definition and its inboxes
  (SMA-799).
