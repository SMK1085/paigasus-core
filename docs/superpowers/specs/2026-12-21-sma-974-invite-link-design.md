# IAM: invite a person with a copyable link and an accept page (SMA-974)

Status: draft for approval. Replaces the invite flow of SMA-930
(`2026-12-19-sma-930-invite-user-design.md`) where the two differ.

## 1. Intent

The invite of SMA-930 does not work well in practice. The admin gets no link. IAM applies an invite
only at the first login, and only when the access token has a verified email claim. Zitadel does not
send this claim, so the first real invite on the homelab failed (`email_verification_unknown`). A
failed invite never works later.

The new flow: an admin enters an email and a role and gets a link. The admin sends the link to the
person by any method. The person opens the link, logs in, sees the organization, team or project and
the role, and accepts.

## 2. Goals

- An admin can invite an email, copy the link, and see the state of the invite.
- A person with a new account and a person with an existing account can both accept.
- An expired, used, cancelled or replaced link shows a clear message and gives no access.
- A wrong email does not use the invite.
- The flow works with an identity provider that does not send `email_verified`.
- The audit log records create, new link, cancel, accept and refused accept, without the token.

## 3. Non-goals

- IAM sends no email.
- Invites for service accounts, or for roles other than the admin and member role of the level.
- A "decline" button. A person who does not want to join does nothing, and the invite expires.

## 4. Anti-goals

- **No hidden apply.** Access comes only from a click on "Accept". The first login never applies an
  invite (Sven, 2026-12-21).
- **No new information about accounts.** The invite calls (create, preview, accept) must not tell an
  admin whether an email has an account in IAM, also not in another organization. The goal covers
  `LookupUserForMembership` (SMA-928) too, since the sweep after SMA-974 (Sven chose option B). That
  call needs `AttachMembership` on the node, and it writes one audit record. It answers only for a user
  in the organization that holds the node. For a user of another organization, the call answers as for an
  email with no account: `NOT_FOUND`, the same body, and an audit record with no user PRN. One query
  reads only users of the organization, so an account of another organization cannot change the
  answer. A small difference in database time remains. A platform admin has no global lookup. The org limit applies to every
  caller. A person with `AttachMembership` on one node can no longer learn whether an email has an
  account in another organization. The member picker names `Invite by email` for a person outside the
  organization.
- **The link alone is not enough.** A forwarded or leaked link must not give access to a person with
  another email.

## 5. Approaches

**Decided by Sven (2026-12-21):**

1. **Remove the automatic match at the first login.** A person joins only through the link. The
   alternative kept the match for providers that send a verified email. It kept two code paths and the
   failure states, and the hidden match was the problem on the homelab.
2. **Accept rule A: the link, an equal email, and `email_verified` not `false`.** The alternatives
   were B (the claim must be `true`; does not work with Zitadel today) and C (only the link; a leaked
   link gives access to anyone).
3. **Always a link.** The form always makes an invite, also when an account with the email exists. The
   alternative added an existing account at once. It told the admin that the account exists, and the
   person did not consent.
4. **The accept page is in the IAM console, and IAM has two new authenticated calls.** The
   alternatives were a page that IAM serves (IAM has no UI and no login flow) and a token in a cookie
   that IAM applies at the login (a hidden apply again).
5. Invites for a team or a project use the same link flow. An invite has one valid link at a time. The
   link expires with the invite. Open invites from IAM 0.7.0 show "No link yet" and "Make link".
6. **Links at every level, also for a team or project admin.** A `team_admin` or `project_admin` has
   no right at the parent org, so it cannot search the org members or invite under SMA-930. Now it can
   make an invite, and IAM checks the org membership at accept (§ 8.4). The alternative was a policy
   change that lets these admins search the org members. It showed every org member to every team
   admin, and the person did not consent.

## 6. The link

- **The token** is 32 random bytes from the OS CSPRNG, encoded as base64url without padding (43
  characters). IAM reuses the `KeyEntropy` port of the API keys (`OsRngKeyEntropy`).
- **IAM stores only a hash**: HMAC-SHA-256 with the pepper of the API keys, over the token with the
  prefix `invitation-link:`. The prefix keeps the two hash domains apart. The hash is deterministic, so
  IAM finds the row by the hash with a unique index. (My call: reuse the pepper, with a domain prefix,
  so the operator needs no new secret.)
- **IAM returns the token one time**, in the answer of `CreateInvitation` and `RenewInvitationLink`.
  IAM cannot show it again.
- **The console builds the link** from its own public origin: `<console origin>/invite/<token>`. IAM
  does not know the URL of the console.
- **Guessing is not possible.** 256 bits of entropy make a request rate limit unnecessary. IAM has no
  such limit today.
- **One link at a time.** `RenewInvitationLink` writes a new hash. The old token then finds no row.
- **No log line, audit record, metric label or error text holds the token or its hash.**

## 7. Data: migration m0023

The table `invitation` (m0022) changes:

| Change | Why |
|---|---|
| Add `link_hash bytea null`, with a partial unique index (where not null) | The hash of § 6. Null for an invite from IAM 0.7.0. |
| Add `link_created_at timestamptz null` | For the console ("link made 2 days ago") and the audit. |
| Keep `failure`, but write null to it in every row | An IAM 0.7.0 replica writes it during a rolling update. The new code never reads or writes it. A later release drops it. |

- A row still goes away on accept and on cancel. The audit log keeps the history.
- `CreateInvitation` still deletes rows that expired more than 30 days ago.
- The index `ix_user_email_lower` of m0022 stays. `LookupUserForMembership` uses it.

**The state** is computed at read time:

1. `expired`, when `expires_at` is not after now.
2. `pending`.

The proto value `failed` and the `failure` enum stay in the proto, so `buf breaking` passes. IAM no
longer sends them. `Invitation` gets the new fields `has_link` (bool) and `link_created_at`.

## 8. IAM calls

`InvitationService` keeps its name. HTTP twins as today.

| RPC | HTTP | Permission |
|---|---|---|
| `CreateInvitation{node_prn, email, role_key}` returns `{invitation, link_token}` | `POST /v1/invitations` | § 8.1 |
| `RenewInvitationLink{id}` returns `{invitation, link_token}` | `POST /v1/invitations/{id}/link` | § 8.2 |
| `ListInvitations{node_prn, limit, offset}` | `GET /v1/invitations?node_prn=` | as today |
| `CancelInvitation{id}` | `DELETE /v1/invitations/{id}` | as today |
| `PreviewInvitation{link_token}` | `POST /v1/invitations/preview` | § 8.3 |
| `AcceptInvitation{link_token}` | `POST /v1/invitations/accept` | § 8.4 |

The token goes in the request body, never in a URL path or a query string of IAM, so that access logs
do not hold it. (My call.)

### 8.1 `CreateInvitation`

The steps 1, 2 and 5 of SMA-930 § 7.1 stay: the permission on the node, the role and the right to
give it, and the email checks. The changes:

- **Remove step 3** (`AttachMembership` on the parent org for a team or project invite). IAM checks
  the org at accept instead (§ 8.4 step 5). So a team or project admin can invite.
- **Remove step 4** (`invitations-unavailable`). The flow no longer depends on an issuer.
- **Remove the refusal `user-already-exists`** and its audit record. IAM no longer looks at the users
  here. So the answer is the same for a new email and a known email.
- **Remove the email lock.** No first login reads invites now.
- A pending invite for the same email and node is still `invitation-already-exists`. An expired one is
  replaced.
- IAM does not check if the person is already a member. Accept is then a no-op (§ 8.4). (My call: a
  check would tell nothing new, but it adds a code path.)
- The answer has the token. The audit record `CreateInvitation` does not.

### 8.2 `RenewInvitationLink`

- Load the invite (`not-found` if absent). Run the checks of § 8.1 (SMA-930 steps 1 and 2) on its node
  and role,
  so that an admin who lost the right cannot make a new link.
- Write a new `link_hash`, `link_created_at = now`, `expires_at = now + 14 days` and `failure = null`
  (a 0.7.0 replica can have set it). This also makes an
  expired invite pending again, and gives a 0.7.0 invite its first link.
- Renew records the admin who renews as the inviter.
- Audit action `RenewInvitationLink`. The actor of the record is the new inviter.
- If the update finds no row (an accept or cancel was faster): `not-found`, no audit record.

### 8.3 `PreviewInvitation`

- **Who may call:** any authenticated human user. A service account or an API key gets `forbidden`.
  The call needs no permission on the node: the token is the permission to see the preview.
- Find the row by the hash. No row: `invitation-invalid`. This covers used, cancelled, replaced and
  unknown tokens. IAM keeps no history of old hashes, so it cannot tell these apart. (My call. The
  message in § 9.3 names all four causes.)
- An expired row: `invitation-expired`.
- **The answer:** the node kind and display name, the name of the parent org for a team or a project,
  the `role_key` (IAM has no role display name; the console prints the label), the display name of the inviter (a user's display name, or the name of a
  service account), the invited email, `expires_at`, and
  `email_matches` (bool) for the caller.
- The invited email is in the answer. The person has the link from the admin, and the admin knew the
  email. The page needs it to say "Log in with anna@x.io".
- A read writes no audit record.

### 8.4 `AcceptInvitation`

**Who may call:** an authenticated human user. A service account or an API key: `forbidden`.

**Before the transaction** (the permission checks read through the pool, as in SMA-930 § 8.2):

1. Find the row by the hash: `invitation-invalid` or `invitation-expired` as in § 8.3.
2. **The email.** Compare the `email_key` of the row with the ASCII lower case of the `email` claim
   of the current access token. If the token has no `email` claim, use the stored email of the user.
   Different: `invitation-email-mismatch`. (My call: the token, because step 3 reads
   `email_verified` of the same token, so both checks talk about the same email. `PreviewInvitation`
   computes `email_matches` the same way.)
3. **The claim.** Read `email_verified` of the current access token with the table of SMA-930 § 8.1.
   `not verified` (the value `false`, `null` or any other value that is not `true`): refuse with
   `invitation-email-not-verified`. `verified` and `unknown` are both accepted (rule A).
4. **The node.** If the node or a parent is archived: `invitation-node-archived`.
5. **The inviter.** The inviter must exist, be active, and still pass the checks of § 8.1 on the node
   and the role, checked with `decide_unaudited`. Else `invitation-inviter-not-permitted`. The admin
   must make a new invite.
6. **The org, for a team or project invite.** If the person is already a member of the parent org,
   this step passes. If not, the inviter must also have `AttachMembership` on the parent org (with
   `decide_unaudited`). Else `invitation-org-membership-required`. The invite stays. The page tells
   the person to ask an org admin. (My call: a separate reason, because the fix is different from
   step 5.)

**In one transaction:**

1. Lock the invite row by id. If it is gone, or its `link_hash` changed: `invitation-invalid`.
2. Lock the node rows and check the status again.
3. Attach the org membership if it is missing, attach the team or project membership if it is
   missing, and give the role if the person does not have it. An existing membership or role is not an
   error.
4. Delete the invite.
5. Write the outbox events and the audit records that `AttachMembership` and `GrantRole` write today.
   **The actor is the person who accepts.** The detail has `invitation_id`, `invited_by` and `source:
   "invitation"`. Also write one record `AcceptInvitation` with outcome Allowed.
6. Commit. Then bump the policy generation and wait for it, so the next request of the person sees the
   role.

**A refused accept** (steps 2 to 6 before the transaction) writes one audit record `AcceptInvitation`
with outcome Denied and the reason. It does not change the invite. So the person can try again with
the right account. An unknown or expired token writes no audit record, because there is no invite to
point to. (My call.)

**The SMA-930 rules stay:** a team or project invite gives the org membership but no org role. No
expected case makes a statement fail inside the transaction. A backend error rolls everything back.
No log line holds the email.

**Accepted window.** As in SMA-930 § 8.2: an inviter who loses the right between the check and the
commit still gives the access.

### 8.5 The first login

- Remove the invite part of `application/first_login.rs`. JIT provisioning stays as it was before
  SMA-930.
- The issuer settings `accept_invitations` and `assume_email_verified` are no longer used. IAM still
  accepts them in the config, so an existing config does not stop the boot, and logs one `warn` line at
  boot for each one that is set. The chart value `oidc.assumeEmailVerified` gets the same treatment. A
  later release removes them. (My call.)
- The validator keeps its three-value result. § 8.4 step 3 uses it. It no longer reads
  `assume_email_verified`, so an absent claim is always `unknown`. Rule A accepts `unknown` and
  `verified` the same way, so the outcome does not change. (My call.)
- **An issuer with JIT off:** a person with no user row cannot log in, as today. So that person cannot
  open the accept page. The runbook says this. Accept does not provision a user. (My call.)

### 8.6 Capabilities

- `iam.invitations` is now always on. It no longer depends on an issuer.
- A new capability `iam.invitation.links` says that IAM has the calls of § 8. The new console shows
  the invite controls and the accept page only when it is present. With an older IAM, the console
  hides the invite controls.

### 8.7 New error reasons

| Reason | gRPC | HTTP |
|---|---|---|
| `invitation-invalid` | `NOT_FOUND` | 404 |
| `invitation-expired` | `FAILED_PRECONDITION` | 410 |
| `invitation-email-mismatch`, `invitation-email-not-verified`, `invitation-inviter-not-permitted`, `invitation-org-membership-required` | `PERMISSION_DENIED` | 403 |
| `invitation-node-archived` | `FAILED_PRECONDITION` | 409 |

(My call. The console maps by reason, not by status.)


`invitation-invalid`, `invitation-expired`, `invitation-email-mismatch`,
`invitation-email-not-verified`, `invitation-node-archived`, `invitation-inviter-not-permitted`,
`invitation-org-membership-required`. The
reasons `user-already-exists` and `invitations-unavailable` stay in the registry, but the invite calls
no longer send them.

## 9. Console (`ts/apps/iam-console`)

### 9.1 "Add a member" becomes "Invite"

**At the org level** the dialog has only the invite form. The user search goes away there, because it
shows the users of all IAM (anti-goal 2).

```
Invite a person
Email  [ anna@example.com              ]
Role   [ Member ▾ ]
       Paigasus sends no email. You get a link to send to the person.
                                              [Make invite]
```

**At the team and project level** the dialog has the same invite form. Only when
`mayI('ListMemberships', <parent org>)` is true (an org admin), it also has a second choice:
"Someone in this organization". This is the picker, limited to the members of the parent org
(`SearchUsers` with the org as scope). It adds the person at once, as today. A team or project admin
sees only the invite form.

After "Make invite" the dialog shows the link:

```
Invite made
Send this link to anna@example.com. It works one time and expires on 4 Jan 2027.
[ https://console.example.com/invite/Xk3…           ] [Copy]
You cannot see this link again. If you lose it, make a new link.
                                                     [Done]
```

- `invitation-already-exists`: "An invite for this email is open. Make a new link in the list."

### 9.2 Invites on the Members page

The "Invited" section stays, with these columns:

```
Invited
Email             Role          Status                 Link
anna@example.com  [Org member]  Expires 4 Jan 2027     Made 2 days ago   Make new link  Cancel
old@example.com   [Org admin]   Expired                —                 Make new link  Remove
bob@example.com   [Org member]  Expires 2 Jan 2027     No link yet       Make link      Cancel
```

- "Make new link" asks for confirmation: "The old link stops working." Then the dialog of § 9.1 shows
  the new link.
- "Make link" and "Make new link" show when `mayI('AttachMembership', node)` is true. "Cancel" and
  "Remove" show as today.
- The failure texts of SMA-930 § 9.2 go away.

### 9.3 The accept page `/invite/[token]`

- The route needs a session. Without one, the existing `returnTo` of `paigasus-auth` brings the person
  back after the login.
- The route goes in a new route group `(invite)` with the session check of `(console)` and the IAM
  client, but without the shell and without org context, because the person may have no membership
  yet. The builder checks that nothing redirects a user with no membership away from it. (My call.)
- **The token in the login flow.** The identity provider never gets `returnTo`: `handleLogin` stores it
  in the login transaction of the session store, and the identity provider gets only `state`
  (`paigasus-auth/src/http/routes.ts`). As first built, the query string of `/auth/login` held
  `/invite/<token>`, so the token reached the access log of the login route and the browser history.
  The sweep after SMA-974 closed this (SMA-974 sweep). For the pages that hold a token in their path, the proxy writes the target to the short
  `__Host-pgs_rt` cookie (30 seconds, `HttpOnly`, `Secure`) and redirects to the bare `/auth/login`. Other pages keep the query, because the cookie is one slot for all tabs and zones.
  `/auth/login` reads the cookie, applies the same `returnTo` rules, stores the target in the login
  transaction and clears the cookie. The query form still works for a login that a link started. A
  target longer than 1024 encoded characters stays in the query. The ingress access log still holds
  the path of the accept page itself; the runbook says so.
- The page sends `Referrer-Policy: no-referrer` and `Cache-Control: no-store`, so the token does not
  leave through the `Referer` header or a cache.
- The server component calls `PreviewInvitation`. The token never goes to client JavaScript except as
  part of the URL that the browser already has.

```
Join Acme
Sven Maschek invited you to the organization Acme as Member.
The invite is for anna@example.com. It expires on 4 Jan 2027.
                                                     [Accept]
```

For a team or project: "…to the team Platform in the organization Acme as Team member."

| Case | Page |
|---|---|
| `email_matches` is false | "This invite is for anna@example.com. You are logged in as other@x.io. Log out and log in with the invited email." No Accept button. A "Log out" button. |
| `invitation-invalid` | "This link does not work. It was used, cancelled or replaced, or it is wrong. Ask the person who invited you for a new link." |
| `invitation-expired` | "This invite expired. Ask the person who invited you for a new link." |
| `invitation-email-not-verified` (after Accept) | "Your identity provider says that your email is not verified. Verify your email, log in again, and open this link again." |
| `invitation-node-archived` | "This organization, team or project is archived. Ask the person who invited you." |
| `invitation-inviter-not-permitted` | "The person who invited you can no longer give this access. Ask an admin for a new invite." |
| `invitation-org-membership-required` | "You are not in the organization Acme yet, and the person who invited you cannot add you to it. Ask an admin of Acme to invite you to the organization first." |
| success | Go to the page of the org, team or project. |

- Accept is a server action with the token from the route parameter. The page does not trust
  `email_matches` for the decision; IAM decides at accept.

### 9.4 Login hint

On the "no organizations" empty state of `/orgs`, add one sentence: "If you got an invite link, open
it again." (My call: a person who logged in first and lost the link knows what to do.)

## 10. Security notes

- **Remaining risk of rule A** (accepted, Sven 2026-12-21): with an identity provider that permits
  self-registration without verification and sends no `email_verified`, a person who has the link can
  register with the invited email and accept. Two things close it: the Zitadel Action that sends
  `email_verified` (then IAM refuses `false`), and `EMAIL_VERIFICATION=true` in Zitadel Login V2. Both
  are homelab changes, outside this work.
- **The link is a bearer secret until it is used.** The admin sends it on a channel of their choice.
  The email check limits the damage of a leaked link to the remaining risk of rule A.
- **No account enumeration.** Create no longer looks at users. Preview and accept need the token, and
  they tell the caller only about the caller's own email.
- **The token is not in logs.** It is in the console URL path. The console must not log request paths
  under `/invite/`. The builder checks the console request logging and the proxy.

## 11. Tests

- **Unit:** token format and entropy source; the hash with the domain prefix differs from the API key
  hash of the same bytes; the state at the exact expiry time; each accept refusal maps to its reason.
- **Postgres:** a team admin invites a person who is an org member (accept works) and a person who is
  not (`invitation-org-membership-required`, the row stays); an org admin's team invite for a person
  outside the org (accept works, the org membership is attached); create, renew (the old token fails), cancel; accept for an org, a team and a project
  invite; accept by a person who is already a member, or already has the role; accept with each
  refusal leaves the row unchanged; accept and cancel at once; accept and renew at once; two accepts
  at once (one wins, the other gets `invitation-invalid`); a 0.7.0 row without a link gets a link;
  m0023 on a database with a 0.7.0 failed row.
- **Request level:** after accept, the next request of the person is authorized for the node.
- **Both transports:** 401 without a bearer; `forbidden` for a service account and an API key on
  preview and accept; the token is never in the audit detail or the HTTP access log.
- **First login:** an open invite for the email of a new user does nothing at the first login.
- **Console:** the dialog at each level, the link dialog, the list in each state, the accept page in
  each case of § 9.3, the page without the capability. One e2e spec: invite, copy the link, log in as
  the invited user, accept, see the org.

## 12. Delivery

- **One PR** for the contracts, IAM, the chart and the console. (My call, as in SMA-930.) The
  capability lets a new console work with an older IAM.
- **IAM 0.8.0 and IAM console 0.10.0.** The release note says: upgrade IAM before the console; during
  a rolling update an old replica can still apply an invite at a first login, as in 0.7.0; send no
  link before every replica has the new version.
- Update `CHANGELOG.md` of both and `docs/ops/RUNBOOK-chart.md` (the deprecated settings, the invite
  flow). The IAM crate has no README.
- The version bumps to 0.8.0 and 0.10.0 go in the separate release PR, as usual. This PR writes the
  changelog entries under `[Unreleased]`.
- `buf breaking` must pass: the change only adds fields, RPCs and values.
- After this ships, close SMA-974 and tell the homelab session about the Zitadel steps of § 10.

## 13. Left to the builder

Module and port names, the SQL, the exact proto field numbers, how the console finds its public origin
(it already builds absolute URLs for the login), the wording of texts not given here, and the layout
of the accept page within the existing design system.
