# SMA-1001: set up an agent in the consoles

Status: approved by Sven on 2026-12-22. Linear: SMA-1001.

"Decided by Sven" marks a decision that Sven made on 2026-12-22. "Proposed" marks a part that Sven
saw in the conversation and accepted in general. "My call" marks a detail that the author filled in.
Sven approved them with this document.

## Why

No console can make an agent ready for use. A user must call the agent host REST API with an OIDC
bearer token to grant a role, create an agent and bind an inbox. On 2026-12-22 the homelab operator
needed a temporary redirect URI, a command-line login and curl to make one demo agent. A normal user
cannot do this.

## Goals

1. The IAM console edits all roles of a member at a node, so also `agent_admin` and
   `agent_event_writer` on an organization.
2. The agents console creates an agent. The form offers only values that the host accepts.
3. The agents console binds an inbox to the caller, or to a service account of the same organization.

## Non-goals

- Edit or archive an agent. Remove or move an inbox (the host has no RPC for that).
- Set the context policy in the form. The host defaults apply.
- Change IAM rules or roles.
- Add a REST route for the new RPC.
- Deploy to the homelab.

## Anti-goals

- The browser never gets the access token.
- The console never weakens the IAM rule that stops a user from using an account stronger than the user.

## Constraints (read in the code)

- `CreateAgent` and `CreateInbox` need `ManageAgents` on the organization. `agent_admin` and
  `platform_admin` hold it. `org_admin` holds only `ReadAgents`.
- `org_admin` can grant and revoke every organization role except a grant of `agent_host`, which
  needs `GrantRole` at Root.
- IAM `CheckPrincipalBind` permits the caller itself, or a service account whose owner node is in the
  organization. For a service account the caller must also hold `IssueApiKey` at the owner node and at
  the organization, and must be able to grant each role that the account holds. A refusal and an
  unknown principal give the same `forbidden` answer.
- An agent has at most one inbox for one principal.
- Only one organization can have active agents on gateway models (`gateway-org-taken`).
- The models come from IAM, not from the host config (SMA-986). The gateway key of the host fixes
  one organization. Only that organization can use these models, and only the `anthropic` ones.
- Server Actions never redirect and never consult `mayI`. IAM and the host decide.

## Approaches

How the agents console gets the valid models, tools and egress limit:

| Approach | For | Against |
|---|---|---|
| **1. New RPC on `AgentService`** (decided by Sven) | Always agrees with the checks of the host. Has an organization and a permission check. | Proto change. The host must have the RPC before the console can use it. |
| 2. More data in service-info | No new RPC | That response has no organization and no permission check for this data. |
| 3. A copy in the console config | No host change | Two lists can differ, and then `unknown-model` comes back. |

Who can bind a service account (decided by Sven): a person who holds both `org_admin` and
`agent_admin`. IAM does not change. A person with only `agent_admin` can bind only themselves.

## Part 1: the agent host

### RPC

`AgentService.GetAgentOptions(GetAgentOptionsRequest) returns (GetAgentOptionsResponse)`

- Request: `org_prn = 1`.
- Response:
  - `repeated string models = 1`: the models that a new agent of this organization can use, sorted.
    The source is `RunCapabilities::model_ids()`. The host keeps a model only when the admission
    rule of `CreateAgent` (`check_model`) accepts it for this organization, and when
    `ContextPolicy::default().validate(...)` passes with the limits that the rule read. The host
    README states this rule.
  - `repeated string tools = 2`: the tool names that `CreateAgent` accepts on this host. `Bash` is
    absent when the host has no `[sandbox]`. The order is that of `KNOWN_TOOLS`. As in `CreateAgent`,
    only the config counts, so `Bash` is present also when the sandbox probe failed at boot.
  - `repeated string egress_allow_domains = 3`: the `[egress].allow_domains` limit, in the form that
    `parse_domain_pattern` accepts. Empty when the host has no `[egress]`. Use `HostPattern::host()`:
    `to_string()` adds the port, and the host refuses that form. Decided by Sven: every `agent_admin`
    can see this list, although it is for the whole host.
  - `bool gateway_org_taken = 4`: true when an active agent of another organization uses a gateway
    model (a served model of the IAM list). The host reads it with the query of the write rule. The write rule stays, because the
    state can change between the two calls. A `scripted` model of a test build is not a gateway model.
- Authorization: `authorize_org` with `ManageAgents`, before any other work. The errors are those of
  the other methods: `invalid-token`, `forbidden`, `iam-unavailable`, `store-unavailable`,
  `invalid-agent-field` (`org_prn`). While the host has no model list, or no limits yet for a
  served model, and no model is usable, the answer is `model-registry-unavailable` (UNAVAILABLE),
  not an empty list.
- `RunCapabilities` gets a method that lists the tool names. `HelikonCapabilities` returns
  `KNOWN_TOOLS`. `AgentAdmin` removes `Bash` when no sandbox is configured, next to the check that
  refuses it.

### Capability

A new capability `agents.authoring` = 17 in `service_info.proto`. The host reports it when the gRPC
listener is on. It means that `GetAgentOptions` is served. The generated code (Rust, Python,
TypeScript) and each capability vocabulary change with it. So do the fixed capability lists in the
host tests (`boot_pg.rs`, `ingress_http.rs`), in the agents e2e world, in `dev-world.ts`, and in
`RUNBOOK-agent-host.md` and `RUNBOOK-chart.md`.

## Part 2: the IAM console, Edit roles

Decided by Sven: **Edit roles** replaces **Change role**. It opens a dialog with a searchable
multi-select. The member list shows at most two roles, and then the number of the other roles.

### The list

```
Name            Email              Role
Ada Example     ada@example.com    [Org admin] [Agent admin] [+2]     ...
Build bot       Service account    [Agent event writer]               ...
Sam Example     sam@example.com    [! No role]                        ...
```

- Order (my call): the admin role of the level, the member role of the level, then the others by label.
- `+2` is a control that a keyboard and a touch user can open. It shows the other role names. Its
  accessible name has those names.
- The role filter still finds a member by a role that the list does not show.
- This applies to the organization, team and project Members pages, because they share one component.

### The dialog

```
Edit roles
Edit the roles of Ada Example on Acme.

Roles
[ Search roles                         ]
4 of 7 selected
[x] Org admin
[ ] Org member
[x] Agent admin
[x] Agent event writer
[ ] Agent host           Only a platform admin can change this role.
[x] Gateway user
[ ] MCP user

                          [Cancel] [Save roles]
```

- It uses `ChecklistPicker` of `@paigasus/ui`. The picker gets two additions: an item can be disabled,
  and a flat mode with no groups and no "Select all". "Select all" is not safe for roles.
- The roles on offer, by level:

| Level | Roles |
|---|---|
| Organization | `org_admin`, `org_member`, `agent_admin`, `agent_event_writer`, `agent_host`, `gateway_user`, `mcp_user` |
| Team | `team_admin`, `team_member`, `gateway_user`, `mcp_user` |
| Project | `project_admin`, `project_member`, `gateway_user`, `mcp_user` |

- IAM has no RPC that lists roles, so the table is in the console. A test holds it to
  `system_roles()` in `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs`, as
  `action-names.test.ts` does for the action names. `roles.rs` must be an input of the Moon task that
  runs the test. Without it, a change of `roles.rs` alone does not run the test. The test also fails
  when it reads fewer than the 13 present roles.
- A held role that is not in the table shows as selected and disabled. A save never removes it.
- A disabled role that is held is in `base` and in `selected`, so no save changes it.
- The action shows under the present rule: the roles are known, and `mayI` permits a grant and a revoke.
- `agent_host` is disabled for a caller who is not a platform admin, as **Remove** is today.
- The admin role of the level is disabled when the member is the last admin, with the present text.
  The dialog still opens, so the other roles can change. Today the whole action is blocked.
- Admin and Member can both be selected (my call). IAM permits it, and Admin includes Member.
- No selected role is permitted (my call). The dialog then says that the member keeps the membership
  but has no access from this node. For a row with grants and no membership, it says that the row
  disappears from the list.
- On the caller's own row, a warning shows when the change removes the admin role: "You will lose your
  admin rights on this organization." The present text says "lose your access", which can be false.

### The command

`editRoles` replaces `changeRole`. The form sends the principal, the node, the roles that the dialog
showed as held (`base`), and the selected roles.

1. Compute `add = selected - base` and `remove = base - selected`. So a role that another admin
   changed while the dialog was open stays as that admin left it.
2. Refuse the save when `add` or `remove` has a role key that is not in the table of the level. An
   unknown held role is in neither, so it does not block a save.
3. Read the present grants. Keep the present refusal when the read is truncated.
4. If `remove` has the admin role of the level, run the present last-admin check. IAM also checks.
5. Grant every role in `add` that is not held. Then revoke `remove`, with the admin role last. A
   caller who removes their own admin role thus keeps the right until the end.
6. A `not-found` on a revoke counts as success, as today.
7. If a write fails after another write succeeded, stop. Report "Some roles were changed." and also
   the present text for the error that stopped the run. Example: the console counts a disabled admin
   and IAM does not, so the last revoke can still get `LastAdmin`. The user must see that reason. The
   page revalidates after every run, as today.

Accepted limit: only the dialog protects `agent_host`, as **Remove** does today. `mayI` fails open. So
after a failed permission read, an org admin can revoke `agent_host` and cannot grant it again.

`Add member` and `Invite` do not change. A service account that is not in the list must first be added
by its PRN. This is an accepted limit (proposed).

## Part 3: the agents console, Create agent

- Route: `/agents/orgs/[org]/agents/new`. The static segment comes before `[agent]`, and `new` is not
  a UUID, so no agent page changes.
- Entry: a **Create agent** link in the Agents section of the organization page. It shows when the
  host reports `agents.registry` and `agents.authoring`, and `mayI('ManageAgents', org)` is true. `ManageAgents` joins
  `IAM_ACTIONS`. `mayI` fails open, and the host still decides.
- The page calls `GetAgentOptions`. `forbidden` gives the 403 page. A host without the capability
  gives the present "not available" text. So does an `Unimplemented` answer, for example after a
  rollback of the host.

```
Create agent
Name          [                                ]
Model         [ claude-sonnet              v ]
Instructions  [                                ]
              [                                ]
Tools         [ ] memory   [ ] send_message   [ ] Bash
Egress domains (optional), one per line
              [                                ]
              This host permits: *.example.com, api.example.org
              [Cancel] [Create agent]
```

- **Model:** a native select with the models of the host. With no model, the page says that no model
  is available for this organization, and it shows no form. With `gateway_org_taken`, the page shows the text
  of `gateway-org-taken` and no form.
- **Tools:** checkboxes with the tools of the host. None is selected at the start (my call). The Create
  agent page offers the four timer tools only when the host has `agents.timers` (the Timers tab of
  SMA-963).
- **Egress domains:** shown only when the host has a limit. One domain on each line. The console splits
  on LF or CRLF, trims lines, and drops empty lines and repeats. The host checks the patterns.
- The action takes one plain argument from controlled inputs, as `putMemoryFileAction` does. A form
  field changes LF to CRLF, and the host would then store a text that the user did not type. The typed
  values also stay after an error.
- The console checks only the simple rules before the call. The name has 1 to 64 code points after the
  trim, with no control character. The instructions have 1 to 32768 bytes. There are at most 64
  domains. The host stays the authority.
- **Success:** the action returns the agent id, and the client goes to the agent page. The action does
  not redirect.
- **Lost answer:** when the present function `resultUnknown` is true for the error, the form says that the agent may exist
  and links to the list. A second try with the same name gives `agent-name-taken`, so it makes no
  second agent.

| Reason | Text |
|---|---|
| `agent-name-taken` | An active agent of this organization has this name. |
| `unknown-model`, `model-provider-unsupported`, `unknown-tool`, `sandbox-not-configured` | The options of the host changed. Reload the page. |
| `invalid-agent-field` with `name`, `instructions`, `tools` or `egress_domains` | A text at that field. For `egress_domains`: a domain is not valid, this host does not permit it, or there are more than 64. |
| `gateway-org-taken` | Another organization already uses the models of this host. |
| `forbidden` | You need the role Agent admin on this organization. |

Any other error uses the present copy of the zone. This includes `model-registry-unavailable`: the
host wrote nothing, and the user can try again. No text repeats a message of the host.

## Part 4: the agents console, Bind inbox

- Entry: a **Bind inbox** button in the Inboxes section of the agent page. It shows when the
  host reports `agents.registry`, `mayI('ManageAgents', org)` is true and the agent is not archived.
  An older host can thus also bind an inbox.
- The dialog has two steps.

```
Bind an inbox to Triage agent

Principal   (o) Me (Ada Example)
            ( ) A service account of this organization
                [ build-bot                 v ]
            ( ) Another service account (PRN)
                [                             ]
                              [Cancel] [Continue]

Bind an inbox for build-bot?
You cannot remove or move this inbox later. Only archiving the agent stops it.
                              [Back] [Bind inbox]
```

- **Me:** the form sends only the choice `me`. The action first checks the session, then reads the PRN
  of the caller with `currentPrincipal()` on the server. The browser does not send it. A failed read
  stops the action before any write.
- **The list:** the dialog reads it with a third Server Action when it opens, so an agent page view
  costs no IAM call for it. The action calls `ListServiceAccounts` with the organization as the owner.
  IAM has no status filter, so the action reads page by page, at most 1000 rows, and keeps the active
  accounts. The dialog shows at most 200 and says when the list is cut off (my call).
- **Another service account:** that IAM call returns only accounts that the organization node itself
  owns. IAM also permits an account that a team or a project of the organization owns. The PRN field
  covers it (my call).
- When `ListServiceAccounts` gives `forbidden`, both service account choices are hidden. The dialog
  says: "To bind a service account, you also need the role Org admin." Another failure hides only the
  list and keeps the PRN field.
- **Success:** the dialog closes and the page shows a message with a link to the new inbox. The inbox
  list has pages in order of id, so the new inbox can be on another page.

| Reason | Text |
|---|---|
| `inbox-exists` | This principal already has an inbox at this agent. |
| `agent-archived` | This agent is archived. |
| `forbidden`, for `Me` | You must be an active member of this organization and hold the role Agent admin. |
| `forbidden`, for a service account | The account is not in this organization, or you do not have enough rights to use it. |

`resultUnknown` decides on a lost answer here too. A second try then gives `inbox-exists`, so it makes no second inbox.

## Server Actions and refresh

- The create and bind actions use `agentClientsForAction()`, which gets an `AgentService` client.
  `AgentsMethod` gets `GetAgentOptions`, `CreateAgent` and `CreateInbox`. No session gives a `relogin`
  result. `lib/console.ts` exports `mayI`, `currentPrincipal` and `iamClientsForAction` from its one
  `createConsoleRuntime` call.
- The present actions of this zone do not revalidate, and this rule stays (my call). After a bind, the
  client calls `router.refresh()`. This is new: no console does it today. The order is: close the
  dialog, show the message, move the focus to the message, then refresh.
- The log has no agent name, no instructions and no domain.

## Tests

- **Host:** options for a caller with and without `ManageAgents`, for an unknown organization, and
  with and without a sandbox and an egress section. One IAM model is too small for the default
  policy, one has another provider, and one other organization uses a gateway model. Also another
  organization, and a host with no model list. Each returned model, tool and domain passes
  `CreateAgent`. This is the test that keeps the options and the checks equal.
- **Capability:** the Rust, TypeScript and Python vocabularies hold `agents.authoring`.
- **`editRoles`:** add and remove in one save, a concurrent change, the last admin, own admin role
  last, a role of another level, an unknown held role plus another change, and a held `agent_host` with
  a caller who is not a platform admin. Also a last revoke that gets `LastAdmin` after a grant.
- **Role table:** equal to `system_roles()` for each level.
- **List:** 0, 1, 2 and 3 or more roles, and the names behind `+N`.
- **Agents console:** each row of the two error tables, the lost answer, `relogin`, and the hidden
  controls for an older host. A text with several lines arrives with LF only. The focus is on the
  message after a bind. The hand-written lists in `actions-structure.test.ts` and
  `agent-host-calls.test.ts` get the new actions and calls.
- **E2E:** one test in each console, against the fakes (my call). In the IAM console, grant and revoke
  `agent_admin` with **Edit roles**. In the agents console, create an agent, then bind an inbox to "Me"
  and to a service account. The fakes get the new calls and `ListServiceAccounts`.
- **Leak test:** extend `token-leak.spec.ts` with the create page, the bind dialog and their actions,
  and raise its minimum number of action answers from 3 to 6.
- **Not proven by a test:** the full flow across both consoles with real services. No present test
  stack runs the agents console with a real host.

## Rollout

One PR. The capability makes the release order safe: a new console with an old host hides **Create
agent**, and an old console ignores the new capability.

## Left to the builder

File layout, component names, the component behind `+N`, and the exact layout inside the design system.
