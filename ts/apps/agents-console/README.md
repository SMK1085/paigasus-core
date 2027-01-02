# `@paigasus/agents-console`

The agents zone of the Paigasus console. It is a Next.js 16 app, mounted at `/agents`. It runs as a
standalone server, beside the other zones of a multi-zone deployment. People use it to operate the
always-on agents of their organizations. Design:
`docs/superpowers/specs/2026-12-18-sma-799-agents-console-design.md`.

Today it has the sign-in, the console shell and these pages:

- Home (`/agents/overview`): the state of the agent host, and a link for each of your organizations.
- The organization page (`/agents/orgs/<org>`): stat cards, then the inboxes that need attention.
- The Agents page (`/agents/orgs/<org>/agents`): the agents of the organization, and **Create agent**.
- The Inboxes page (`/agents/orgs/<org>/inboxes`): the inboxes that you operate in the organization, with the
  filters "Needs attention" and "All inboxes".
- The page of one agent with its inboxes, the page of one inbox (tabs Events, Runs, Approvals, Timers and
  Memory) and the page of one event.
- The list of pending approvals of an organization.
- The setup of an agent (see "Create an agent and bind an inbox").
- The pages of an external agent, with a page to call it (see "External agents").

The side menu has **Home**. Under "Organization" it has **Overview**, **Agents**, **Inboxes** and
**Approvals** for the selected organization. **Agents** needs `agents.registry`, **Inboxes** needs
`agents.operations`, and **Approvals** needs `agents.approvals`.

The Inboxes page has the query `?inboxes=attention|all`, and the default is `all`. The organization page reads
no query. It always shows only the inboxes that need attention. A caller with no role sees their own inboxes
on the Inboxes page, and those that need attention on the organization page. The Agents card says "No access". The Agents page answers 403 for that caller.

Two actions write on the operator pages. The owner or an admin replays a dead event on the event page. The replay asks for a
confirmation. A second dialog follows when the replay ends an open approval, and only the owner can confirm it.
After a replay, the page asks the host for the progress every 3 seconds, at most 40 times, with one request at a
time. Then it shows a Reload link. The owner approves or denies a pending call in the queue or on the approvals tab.
An admin sees the row and never the prompt, and has no button. The text of a lost answer says "The result is not
known. Reload to see the state." It never says that nothing happened.

A page needs the capability of its section: `agents.registry` for the agents, `agents.operations` for the inboxes,
events and runs, `agents.approvals` for the approvals, `agents.memory` for the Memory tab, `agents.timers` for the
Timers tab, and `agents.external` for the external agents. A new credential of an external agent also needs
`agents.external.credential`. A host that does not answer is a different state from a
host that lacks a capability. A host with only `agents.registry` shows the agent pages, and no page
calls `OperatorService` on it.

## Create an agent and bind an inbox

The link **Create agent** is at the head of the Agents page. It needs the capability
`agents.authoring`. The form offers the models, the tools and the permitted egress domains of the host.
The models are the models in IAM of the organization of the agent host, of the providers `anthropic`,
`openai` and `openai_compatible`. A model that supports only the Responses API is also offered.
Another organization gets no model.
It offers the four timer tools (`schedule_follow_up`, `create_schedule`, `list_timers`, `cancel_timer`) only
when the host has the capability `agents.timers`. An agent with `schedule_follow_up` or `create_schedule` must
also have `list_timers` and `cancel_timer`.

The button **Bind inbox** is in the header of the Inboxes card on the agent page. It needs `agents.registry`. An archived
agent has no button. The dialog has two steps: choose the principal, then confirm. The principal is you, an
active service account of the organization, or a service account that you give by its PRN.

- To create an agent and to bind an inbox, you need `ManageAgents` on the organization. The role
  **Agent admin** gives it. The role `platform_admin` gives it too.
- To bind a service account, you also need the role **Org admin**. A `platform_admin` needs no other role.
- A service account of a team or a project is not in the list. Enter its PRN.
- You cannot undo a bind. You cannot remove or move an inbox. If you archive the agent, the inbox stops.

The console hides the link and the button from a user with no `ManageAgents`. IAM and the host decide.

## External agents

An external agent is an agent that runs outside the platform and that the gateway can call. The agent host
holds its registration (`ExternalAgentService`). The Agents page has the section **External agents** below the
hosted agents. A host with no `agents.external` shows no section, no link and no error, and the console makes
no call to that service.

| Page                                              | What it does                                                                                                                     |
| ------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| `/agents/orgs/<org>/agents`                       | The section with the table, and **Register external agent**                                                                      |
| `/agents/orgs/<org>/agents/external/new`          | The register form, with an optional credential                                                                                   |
| `/agents/orgs/<org>/agents/external/<agent>`      | One agent, with Enable or Disable, Archive, **Edit** and the cards **Credential**, **Who can call this agent** and **Framework** |
| `/agents/orgs/<org>/agents/external/<agent>/edit` | The edit form. The label cannot change. A new URL asks about the stored credential                                               |
| `/agents/orgs/<org>/agents/external/<agent>/call` | A conversation with the agent through the gateway                                                                                |

- The section has its own page token, `externalPageToken`. A link of one list keeps the token of the other
  list. `?archived=1` applies to both lists, and it drops both tokens.
- The rights for the two lists are independent. The role `external_agent_registrar` has only
  `ManageExternalAgents`: the page shows it a no-access text in place of the hosted agents, and the external
  agents. The page is a 403 only when the host refuses both lists.
- To change an external agent, you need `ManageExternalAgents` on the organization. The register link asks
  `mayI()`. On the pages of one agent, the answer of the host decides: `address_redacted` is false only for a
  caller with that permission.
- The table never shows the path of an address. The agent page shows the full address only when the host sends it.
- The edit page answers 403 for a redacted address. So the console never writes a redacted address back. An
  update holds only the changed fields and the version that the page read.
- A disable sends no version, so it works at once. An enable sends the version. Enable, disable and archive ask
  for a confirmation. No call restores an archived agent.
- A disable and an archive stop new calls. They do not stop a tool that runs in the agent.
- The label, the description and the address are plain text. The console makes no link from an address.
- The column "Framework" and the card **Framework** are in "The framework of an external agent" below.
- The column "Status" comes from the probe of the gateway and from the last call (SMA-1047). The first line that
  applies gives the status:
  1. The last probe got no HTTP answer: "Not reachable".
  2. The agent refused the credential at the last call: "Not authorized".
  3. The last probe got an HTTP answer that is not a success: "Not reachable".
  4. The last probe was a success: "Reachable".
  5. Else: "Not checked".
- "Last check" is the time of the last probe of the gateway. It shows a dash before the first probe. The agent page
  also shows the cause, the last success and the credential result. A new credential, or a removal, sets the
  credential result back to "Not known".
- An old probe result stays. When no gateway probes the agent, the probe result and "Last check" do not change,
  so read the status with the time of the last check. A call can still change the credential result, and with
  it the status, also when the probe is off.
- An active hosted agent and an active external agent cannot have the same name. The case counts between the
  two kinds. It does not count between two external agents.
- When a change fails because the page is old, the page refreshes as soon as the user closes the dialog. The same
  applies when the browser loses the answer, because the change can be complete.
- The edit form says at a new URL that the change ends the open runs of the agent and needs time.

### The credential of an external agent

An external agent can have one bearer credential (SMA-1045). The gateway sends it to the URL of the agent. No answer
of the host holds the value, so the console never shows it.

- The agent page shows `Set` or `Not set` to each user who can open the page. Only a user with
  `ManageExternalAgents` gets the card **Credential**, and can change the credential.
- The card has **Set credential** or **Replace credential**, and **Remove credential** when a credential is set. Each
  change asks in a dialog. An archived agent has no button.
- The register form has an optional credential field.
- With no capability `agents.external.credential`, the console shows no credential field. The register form and the
  card say that the operator did not set up credentials. **Remove credential** stays, because a removal does not need
  the capability.
- A new URL needs a decision about a stored credential. The edit form then shows **Enter a new credential** and
  **Remove the credential**. With no capability, it shows only the removal.
- The edit form shows no credential field when no credential is set. Use the card **Credential** after the save.
- The console compares the typed URL text, with no spaces around it. The host compares the parsed form. So
  `https://a.example.com` in place of `https://a.example.com/` shows the choice, although the host sees no change.
- The dialogs and the edit form keep the URL and the version from the time when they opened. A late refresh then gives
  a version conflict. So the console never sends a credential to a URL that the user did not see.

The clear value has a short life:

1. The field is uncontrolled (`app/_components/external-credential-field.tsx`). The value stays in the DOM, so no
   React state holds it. The field has no `name`, and the server markup does not have it.
2. A submit calls `takeCredential` (`app/_components/external-agent-submit.ts`). It reads the value and empties the
   field.
3. The value goes to the Server Action as an argument.
4. The action sends it to the agent host with gRPC. No result and no log line holds it.

A new field for a secret must have these properties:

- It is uncontrolled.
- It has no `name` and no value.
- It exists only after hydration.
- It has `autoComplete="new-password"`.
- The submit empties it.

The console also has these rules:

- After a refused submit, the page says "Enter the credential again" only when the submit took a value and a second
  try can work (`canEnterAgain`).
- A registration can take a credential and then fail. A submit with an empty field then makes no call. Enter the
  credential again, or select **Register with no credential**.
- An agent host that is too old ignores the credential field, and gives no error. So the action compares
  `credentialSet` of the answer with the request, for a registration and for a new URL. When the host did not store the
  credential, the toast says it (`credentialMissing`).
- `tests/e2e/token-leak.spec.ts` gives credentials to an external agent. It then searches the responses, the URLs, the
  console, the browser storage, the page, the input fields and the server log for each value.

### Who can call an external agent

The card **Who can call this agent** (SMA-1073) is on the page of the agent. The code is in
`app/(console)/orgs/[org]/agents/external/access/` and in the `agent-access*` files of `app/_components/`.

- The card lists each principal with the role `agent_user` at this agent or at the organization. A principal has one
  row. Only a role at the agent has **Remove**. The Members page of the IAM console changes a role at the organization.
- The list does not show a platform admin or a custom policy. The card says so.
- You need `ListRoleGrants` at the agent to see the list, and `GrantRole` and `RevokeRole` at the agent to change it. An
  `org_admin` holds the three. `agent_admin` and `external_agent_registrar` do not hold them. The card needs `iam.authz.cedar`.
- **Give access** finds a person with a search in the organization (`SearchUsers` with the scope of the organization). IAM
  gives only people of the organization that the caller may read. Add another person to the organization first. For a
  service account, select one of the list or enter its PRN. IAM does not check the kind or the organization of a PRN, and the dialog
  says so.
- The browser sends no role. The server always grants `agent_user`.
- IAM does not know the agents. So the action reads the agent from the agent host first. It writes nothing for an
  archived or unknown agent, and nothing when the host does not answer. A disabled agent can get a grant.
- IAM has the setting `authz.agent_grants_enabled`, which is off by default. No capability shows it. When it is off, the
  dialog says that nothing is changed and names the setting. **Remove** works when it is off.
- **Remove** revokes a grant only when it is `agent_user` for this principal at this agent. After the removal, the
  action reads the role at the organization again. When that role still gives access, the card says so.
- When an answer is lost, the dialog says that the change may be complete. The page loads again when the dialog closes.
- A change takes effect after at most about 30 seconds. A call that runs does not stop.
- The list reads at most 1,000 people and 1,000 service accounts for each scope, and says when it is cut.

### The framework of an external agent

The agent host holds the framework that the gateway detected and the value that an admin declared (SMA-1050).
The value is for display only. The console shows it (SMA-1054).

- The column "Framework" shows the effective value with its source: "detected" with the confidence, or "set by
  an admin". An unknown value shows `unknown`.
- The card **Framework** on the agent page shows the effective value, the detected value with its version and
  confidence, the evidence and the earlier detected values. For an unknown value it says why.
- The note "The detected value is a hint from signals of the agent. It is not verified." is on the card and
  below the table.
- A user with `ManageExternalAgents` gets **Set framework** (or **Change framework**) and **Clear declared
  value**. The admin selects a known framework, or enters a custom name of at most 64 characters. The change
  sends the version of the agent, so a change of another admin gives a conflict. An archived agent has no button.
- A framework name, a version, a rule and an evidence value can come from the agent side. Each one is plain
  text in `<bdi>`.
- An older agent host sends no `effective_framework`. The console then shows `unknown`, with no card, no note
  and no control. No capability shows this setting.
- The card does not promise a detection. The detection from model calls does not exist (SMA-1053).

### Call an external agent

The link **Call** is on the page of an enabled agent with the protocol AG-UI. The page sends a text to the agent
and shows the answer while it arrives. Each tool call shows with its name, its arguments and its result.

- `ReadAgents`, `ManageExternalAgents` and `InvokeAgent` are three independent rights. The page reads the agent from
  the agent host, so it opens with one of the first two. Only the gateway checks `InvokeAgent` (role `agent_user` on
  the organization or on the agent), for each call. So a person can open the page and get a refusal: the page then
  names the role. The gateway gives the same 404 for a missing right, a disabled agent and an unknown agent.
- The page needs the entry `gateway` in `PAIGASUS_SERVICES`. Without it, and for an agent that nobody can call, the
  page shows an explanation and no field. The gateway reports no capability for external agents. So the page finds
  out only after a call that the feature is off there.
- The browser posts to `/agents/api/agent-run` (`lib/agent-run-route.ts`). The route checks the Origin, the content
  type, the session, the size (4 MiB) and the form of the body, in this order. Then it calls
  `POST /agents/{label}/ag-ui` of the gateway with the access token of the person.
- An error answer of the route holds a code of `app/_components/agent-call-failure.ts`, a presentation and the
  correlation id. It never holds a text or an unknown code of the gateway. An answer with no such code is not from the
  console, for example the error page of a proxy. Unless its status is 4xx, the page then warns that the agent may have
  the message. The route has the same rule for the gateway: a 5xx with no code of the error registry gives `no-stream`,
  which has this warning.
- The gateway has two answers about the credential of the agent. For `agent-credential-refused`, the agent refused the
  authentication of the gateway: the credential is missing or wrong. The page names the delay of a change (30 s, at most
  300 s). For `agent-credential-unavailable`, the gateway could not open the stored credential. It did not call the agent,
  so the page does not say that the agent may have the message.
- The stream passes unchanged. The text of the agent is thus as the agent sent it. If an agent writes its own
  address into a text, the person sees it.
- The reader (`app/_components/agui-stream.ts`) ignores an event type that it does not know. It reads the old forms
  of Helikon (SMA-1066) and both forms of an interrupt. Its tests use the recorded streams in
  `docs/spikes/sma-1065/fixtures`.
- The conversation is only in the memory of the tab. Each request sends all messages. A tool call with no result
  gets an error text as its result, because the gateway refuses a history without it. The text is only in `content`,
  because some agents give `content` and `error` to the model. "New conversation" asks in a dialog,
  because it removes all messages. Then it makes a new thread id.
- **Stop** closes the request of the browser, and the server closes its request to the gateway. It does not stop a
  tool that runs in the agent now.
- An event or an answer of a removed run, or of a page that is gone, changes nothing: `agent-call.tsx` changes a run
  only by its id, and the page of each agent has its own state (`key`).
- The page cannot answer an interrupt. It then permits only a new conversation, also when an error, an unreadable
  event, a too long answer or a Stop follows the interrupt.
- The next request does not hold the message of a refused call, or of a failed run with no output. The page says so at
  that message, and for a failed run it warns that the agent may have the message. The text goes back into the field when the field is empty, and never over a text of the person.
- The page shows the first 20 000 characters of a text, and each text has a maximum height with a scroll bar. It
  ends a run that is longer than 4 Mi characters.
- Each text of the agent has a side line, and each text of the console in a message has the badge "Console". So an
  agent cannot imitate a text of the console. Put a new text of the agent into `AgentFrame`, and a new text of the
  console into `ConsoleNote` (`app/_components/agent-call-view.tsx`).
- An agent can send some or all of its messages only in `MESSAGES_SNAPSHOT`. At the end of a run, the page adds the
  messages of the last snapshot that come after the question of this run and that were not streamed. It finds a streamed
  text by its id, or by its words when the agent uses other ids there. It never shows an older message as a new one.
  When it cannot tell if a message is new, it adds nothing and says that a part can be missing
  (`app/_components/agent-call-snapshot.ts`).
- After the last event of a run, the page reads on for 7 s at most and drops the rest. The gateway gives the agent 5 s
  after that event, for example to store its state, so the gateway ends the answer first. The next message does not
  wait. The gateway counts such a call as an open run, so the page keeps 3 of them at most and closes the oldest one. A
  new conversation and a page that goes away close all of them at once.
- The page needs a gateway release later than 0.11.0 with `[agents]` on. Gateway 0.11.0 does not have the route
  (SMA-1040), and a call then gives the text "The gateway has no route for external agents."
- The gateway sends a keep-alive comment while the agent is silent. The console needs it: the `fetch` of Node.js ends
  an answer after 300 s with no byte. The gateway ends a run after 600 s with no event of the agent, and after
  3600 s in total. The page then says that the answer reached a time limit of the gateway. The chart ends an answer after 10 minutes, also when the
  agent sends events (`zones.agents.console.httpRouteTimeouts.request`).

## Patterns of the pages

The shared parts come from `@paigasus/ui`. Do not copy one.

- Each page exports a static `metadata.title`. The layout adds `· Paigasus Agents`. A title holds no name from the data.
- A button is `Button` or `SubmitButton`. A `Link` that looks like a button keeps the class constant, because `Button` has no link form.
- A destructive or final action asks in a `ConfirmDialog`. The console calls no `window.confirm`. The only dialog of the browser is the `beforeunload` guard of the memory editor.
- A success shows a toast when the form, the dialog or the row goes away. The console calls the toast where the answer arrives, never in an effect. An error stays on the page.
- A time is a `DateTime` (`22 Dec 2026, 08:00 UTC`). The timer texts use `formatDateTime`.
- The memory file list sorts by path, and has a filter when it has more than 10 files.
- A table is a `DataTable`. For a server-paged table, `app/_components/<name>-table.tsx` is a server component that makes the view rows. `<name>-table-definition.tsx` is the client file with the columns. `memory-files-table.tsx` is the exception: it is a `'use client'` definition file, and `memory-files.tsx` is its parent. A row holds only the fields that the table reads, because each field goes to the browser.
- A table shows its own pager (`tablePager`). The approvals are not a table, so their pager is in the footer of the card (`listPager`).

## Rules that the code depends on

- Every file in `lib/` starts with `import 'server-only'`. A client component that imports one fails the build.
- The browser never gets an access token or the address of the agent host.
- Use `callAgents` (`lib/agents.ts`) for every call to the agent host. It logs the event `agents.call_failed`. The log line holds no path and no text of an agent.
- Show the text of an agent as plain text only. This holds for an event body, a prompt, arguments, an output and an error. Each such text is isolated against bidirectional control characters (`<bdi>`, or `unicode-bidi: isolate` for a block). A title or a crumb takes a string. `agentLabel` and `inboxLabel` (`lib/crumbs.ts`) remove the bidi controls from the name. The breadcrumbs isolate each label.
- A page file exports only its default function. Put a text constant in a component file.
- A list of runs cuts a run output and a run error at 20 000 characters on the server. The event page shows all of it.
- The server removes the private fields for an admin. A page reads them only through `lib/operator-view.ts`, and only when the ACCESS value of the answer allows it. For an admin the page shows "Only the owner can see this". It never decides from an empty value.
- The operator pages (inbox, event, approvals, the Inboxes page and the inbox card of the organization page) pass plain views to a component, never a whole proto message. A view holds the fields that the page shows. The agent list and the agent detail still pass `Agent` and `Inbox` messages to server components. These two messages hold no private field.
- `lib/console.ts` holds the only `createConsoleRuntime()` call. It exports only the accessors that the app uses.
- `proxy.ts` imports only `@paigasus/auth/middleware` and `next/server`.
- The cell of the Replay button keeps the `key` on its root element. A second death of an event changes the key, and the user gets a new button.
- Relative imports have no file extension (Turbopack, see `ts/CLAUDE.md`).
- No `NEXT_PUBLIC_` variable (`repo:next-public-free`). The server reads every deployment value at request time.
- No `loading.tsx` under `app/(console)`. It makes Next send status 200 before a page can answer 403.

## The memory editor

The tab Memory of an inbox lists the memory files of the agent. The owner of the inbox opens, creates, edits
and deletes them. An admin (the role `agent_admin`) sees paths and sizes only, except an admin of a
service-account inbox, who has the rights of the owner. Another admin gets "Only the owner can read or change
a file." A host with `worker.enabled = false`, or a failed lookup of the principal, treats a service account as
a person. The admin then sees paths and sizes only.
The server renders the file list. A Server Action reads and writes the content, which goes as a string in
a plain argument object and never as a form field, because a form field changes LF to CRLF.

- The tab is hidden without `agents.memory`. A direct `?tab=memory` then shows Events. A host with
  `memory.backend = "s3"` does not report the capability, so it has no Memory tab.
- A delete asks in a dialog. The dialog stays until the answer is there, and it shows a refusal. A
  conflict closes it, because the page shows what to do next.
- Opening another file, a new file or Close asks "Leave without saving?" when the text is not saved.
- A save needs a change. The button is off while the text equals the loaded text.
- A file with a CR character is view only, because a textarea changes CR to LF. A file over 131,072 bytes is
  view only. The editor limit is the smaller value of the host limit and 131,072 bytes. The user who may edit can
  still delete such a file.
- A conflict keeps the text of the user. The page loads the newer text next to it, and the user chooses "Keep
  my text" or "Use the newer text". Only a new Save then writes.
- A tab switch loses a text that is not saved. The page shows a note. Client navigation has no hook to stop it.
- A path is visible to an admin. The editor says so next to the path field. A path and a content never go
  into a URL or a log line. `next.config.ts` turns off `logging.serverFunctions`, so
  `next dev` does not print the arguments of an action.
- The decisions of the editor are in the pure reducer `app/_components/memory-model.ts`. It has Node tests.
  This app has no jsdom. Clicks, focus and timers have browser tests.

## The Timers tab

The tab Timers of an inbox lists the timers of the agent. A timer is a follow-up or a schedule. The
filter "Live" shows the active and paused timers. The filter "Failed" shows the failed timers. The
query is `?tab=timers&timers=live|failed`. A missing or unknown value means "Live". The list pages
with the opaque `pageToken`, 50 rows for each page.

- The tab is hidden without `agents.timers`. A direct `?tab=timers` then shows Events, and the
  console makes no timer call.
- The owner and an admin can pause, resume and cancel. Pause and Resume have no dialog. Cancel asks
  for a confirmation ("Cancel the timer" or "Keep the timer"), because a cancel is final.
- The note and the failure text are for the owner only. An admin of a person's inbox sees "Only the
  owner can see this". The page reads both fields only when the access value of the answer allows
  it, whatever the host sent. This holds also for the answer of a change.
- A timer row has no button for an archived agent, for a `failed`, `done` or `cancelled` timer, and
  for an unknown status of a newer host. The page then shows "Unknown status".
- The server makes every time text of a timer, such as `22 Dec 2026, 08:00 UTC`. A schedule with its
  own zone shows both: `22 Dec 2026, 08:00 UTC (22 Dec 2026, 09:00 Europe/Berlin)`. A follow-up uses
  `UTC`. A zone that the console does not know falls back to UTC, with a note.
- A paused follow-up whose time is past says that it fires at once on a resume. A paused schedule
  says that it fires at the first slot after a resume. The console server decides "past" with its own
  clock. The host decides with the database clock, so the hint can differ by a few seconds.
- After a change, the row shows the timer of the answer. A cancelled row stays, with no button,
  until the next list read. A resume that answers `failed` shows the row as failed.
- If the host answers `timer-not-active` or `not-found`, the panel reads the list again with the
  same filter and page, and shows a notice. If the page token is not valid, the panel shows the First
  page link.
- A change with no answer after 20 seconds, or a failed call, shows "The result is not known". The
  notice offers "Load the list".
- The cron text, the zone text, the note and the failure text are agent text. The page shows them as
  plain text. The console has no edit, no create and no page for one timer.
- The decisions of the panel are in the pure module `app/_components/timer-model.ts`. It has Node
  tests. Clicks and the dialog have browser tests.

## Environment

The server reads these variables at the first request. If one value is not valid, every request fails.

| Group      | Variables                                                                                                                                                                                                          |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Zone       | `PAIGASUS_ZONE=agents`, `PAIGASUS_ZONES` (JSON, the same in every zone)                                                                                                                                            |
| Auth       | The `authEnvShape` keys (`ts/packages/paigasus-auth/README.md`). `PAIGASUS_SESSION_STORE=redis` is mandatory when `PAIGASUS_ZONES` names more than one zone.                                                       |
| Discovery  | `PAIGASUS_SERVICES` (JSON, the HTTP addresses). The entries `iam` and `agents` are required. The entry `gateway` is optional: the call page of an external agent needs it. `PAIGASUS_DISCOVERY_*_MS` are optional. |
| IAM        | `PAIGASUS_IAM_GRPC_URL`: the gRPC address of IAM. It is an absolute `http:` or `https:` URL with no credentials, no query and no fragment.                                                                         |
| IAM CA     | Optional `PAIGASUS_IAM_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of IAM's gRPC certificate. Read the section below.                                                                                |
| Agent host | `PAIGASUS_AGENTS_GRPC_URL`: the gRPC address of the agent host. The same rules apply. It is required.                                                                                                              |
| Agents CA  | Optional `PAIGASUS_AGENTS_GRPC_CA_PATH`: an absolute path to a PEM file with the CA of the agent host's gRPC certificate. Read the section below.                                                                  |

### `PAIGASUS_IAM_GRPC_CA_PATH`

Set it when IAM serves gRPC over TLS with a certificate of a private CA. The value is an absolute path to a PEM file with one or more certificates. The console gives TLS the certificates only, not the comments of the file.

- The CA **replaces** the default trust for the IAM connection. It applies to no other connection.
- With no variable, the console trusts the default roots of Node.js and `NODE_EXTRA_CA_CERTS`.
- Use it only with an `https:` value of `PAIGASUS_IAM_GRPC_URL`. With an `http:` value, the config parse succeeds, but each IAM call fails.
- The empty value is not permitted. To trust the default roots, do not set the variable.
- The console reads the file at the config parse and keeps the certificates. Restart the console after a change of the CA.

When the parse fails, the console is not ready, and the readiness probe logs only `readiness.runtime_failed`. Call `/agents/healthz` one time: it answers 500, and the log then names the variable, but not the cause. The possible causes are:

- The value is empty or is not an absolute path.
- The file does not exist or cannot be read.
- The file holds no certificate, or it holds a certificate that cannot be read or is cut.
- The file holds a PEM block with a label other than `CERTIFICATE`, for example `TRUSTED CERTIFICATE`.
- The file holds the text `PRIVATE KEY`, also in a comment.

### `PAIGASUS_AGENTS_GRPC_CA_PATH`

Set it when the agent host serves gRPC over TLS with a certificate of a private CA (`[grpc_tls]` of the agent host). It follows each rule of `PAIGASUS_IAM_GRPC_CA_PATH` above, for the connection to `PAIGASUS_AGENTS_GRPC_URL` only. The CA of IAM does not apply to the agent host, and this CA does not apply to IAM. If one CA signs both certificates, set both variables.

The app needs a real OIDC provider, an IAM and an agent host. For local work, the dev stack
(`pnpm --dir ts dev:stack`, Docker required) starts fakes of all three and serves this zone at
`https://127.0.0.1:8443/agents`. To turn the zone on in a cluster, read `docs/ops/RUNBOOK-chart.md` § 12.

## Commands

Put the proto shims on `PATH` first:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
```

| Task                                       | Command                                |
| ------------------------------------------ | -------------------------------------- |
| Build (asserts the standalone `server.js`) | `moon run agents-console-ts:build`     |
| Unit and integration tests, Tailwind guard | `moon run agents-console-ts:test`      |
| Type check                                 | `moon run agents-console-ts:typecheck` |
| End-to-end tests (Playwright)              | `moon run agents-console-ts:test-e2e`  |

No task needs Docker or a live service. `test-e2e` needs the Chromium of Playwright: `pnpm --dir ts/apps/agents-console exec playwright install chromium`.

## Test tiers

- **Unit** (`tests/unit`, vitest).
- **Integration** (`tests/integration`, vitest). The tests use real gRPC to a fake IAM and a fake agent host of `@paigasus/console-core/testing`.
- **Built server** (`tests/standalone-runtime.test.ts`, `tests/standalone-staging.test.ts`, vitest). The tests start the standalone server that the `build` task made.
- **End to end** (`tests/e2e`, Playwright). Chromium opens the standalone server through a TLS terminator. The identity provider, IAM and the agent host are fakes in the test process. No test writes into the build tree.

## Known limits

- An organization link on Home opens `/agents/orgs/<org>`, the organization page. A row of the Agents page links to `/agents/orgs/<org>/agents/<agent>`.
- A stat card counts only the first page of its list. A "+" after the number says that the list has more pages.
- The three inbox cards count only the inboxes that you operate.
- The organization page shows only the first page of the inboxes that need attention. It has no pager. The link "All inboxes" opens the Inboxes page.
- Each list pages with an opaque token. The Inboxes page uses `inboxPageToken`.
- The Agents page pages with an opaque `pageToken`. It has a Next link and a First page link, and no previous link.
- The organization list comes from `myScopes()`, which reads at most 50 scopes. An archived organization is not in the list.
- `lib/auth.ts`, `lib/console.ts`, `proxy.ts` and the adapters of the error views are per-app copies. Nothing compares them with the copies of the other zones. The markup of the error views is in `@paigasus/app-shell`.
- A page after the end of a table shows "No more rows." and a First page link.
- The state `absent` of the agent host does not occur in a deployment: `lib/config.ts` refuses a service map with no `agents` entry.
