# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. The version source is the `version` field of this app's
`package.json`. release-plz does not process this app (SMA-688, spec D1).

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
