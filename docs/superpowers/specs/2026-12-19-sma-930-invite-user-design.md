# IAM: invite a person before the first login (SMA-930)

Status: approved by Sven, 2026-12-19, after a builder check and an adversarial challenge. Linear: SMA-930. Related: SMA-928 (user search and picker), SMA-931
(Members page), SMA-932 (last-admin guard).

"My call" marks a choice that the writer made and that Sven did not decide in the conversation.

## 1. Intent

A user exists in IAM only after the first login. So an admin cannot give access to a new person
before that login, and the new person first sees "You do not have access". The admin must wait,
then find the person and add them.

With this work, an admin enters the email and the role of a person who has never logged in. When
that person logs in for the first time with a verified email, the access is there.

## 2. Goals

- G1. An admin of an org, team or project can invite a person by email, with a role at that node.
- G2. The first login with a verified email gives the membership and the role in the same request.
- G3. The Members page shows the invites of the node. An admin can cancel an invite.
- G4. An invite expires after 14 days.
- G5. An email that the identity provider did not verify never gets access through an invite.
- G6. An admin can see why an invite did not give access.

## 3. Non-goals

- **IAM sends no email.** The admin tells the person (Sven's decision, 2026-12-18).
- IAM does not make an account in the identity provider.
- An invite for a role other than the admin or member role of the level.
- An invite for a service account.
- A change to the first login of a person who has no invite.
- A limit on the number of invites of a node.

## 4. Anti-goals

- A person takes the access of another person with an unverified email.
- An admin gives through an invite what that admin cannot give directly.
- An admin who lost the admin role still gives access through an old invite. One window stays open: see
  the accepted window at the end of § 8.2.
- An invite looks pending when it can never give access.

## 5. Approaches

1. **A separate invite record (chosen by Sven, 2026-12-19).** A new table holds the email, the
   node, the role, the inviter and the expiry. IAM makes the user, the memberships and the grants
   at the first login, in one transaction. Cancel and expiry touch only the invite. It needs new
   RPCs, and the Members page must also read invites.
2. **A user made in advance.** The user, the membership and the grant exist at once, and the first
   login links to that user. The member list needs few changes. But an org admin could reserve any
   email in all of IAM, a person with an unverified email could not log in, and cancel needs a
   "delete user" function that IAM does not have.

Sven also accepted these points with approach 1: who can invite (§ 7.1), the org membership of a
team or project invite (§ 7.1), 14 days (§ 6), no access for an unverified email with a per-issuer
option (§ 8.1), and that an invite does not open an issuer with JIT off (§ 8.4).

## 6. Data

A new migration, m0022, adds the table `invitation`:

| Column | Meaning |
|---|---|
| `id` uuid, primary key | |
| `email` text | The email as typed, after the checks of § 7.1 step 5. |
| `email_key` text | The email in ASCII lower case. The match key. |
| `org_id`, `team_id`, `project_id` uuid | Exactly one is set. Foreign keys with `ON DELETE CASCADE`, as in `membership`. |
| `role_key` text | The admin or member role of the level. Foreign key to `role`. |
| `invited_by` text | The PRN of the inviter. |
| `created_at`, `expires_at` timestamptz | `expires_at` is `created_at` plus 14 days. |
| `failure` text, null | Why the first login did not apply the invite (§ 8.3). |

- One row for each `(email_key, node)`: a unique index for each of the three node columns.
- Indexes on `invitation.email_key`, and on `lower(email COLLATE "C")` of the `user` table. An
  operator can build the second one `CONCURRENTLY` before the upgrade. The migration then only checks
  it, as m0012 does.
- **A row goes away when the invite is accepted or cancelled.** The audit log keeps the history. So
  the table holds only invites that an admin can still act on. (My call.)
- **Old rows go away too.** `CreateInvitation` deletes every row that expired more than 30 days ago,
  and `ListInvitations` does not return such rows. So IAM does not keep the emails of people who
  never joined, and no new background job is needed. The delete occurs only at a later
  `CreateInvitation` call. So a row and its email can stay longer than 30 days when nobody creates
  an invite. (My call.)
- The 14 days and the 30 days are constants, not settings. (My call.)

**The state of an invite** is computed at read time, in this order:

1. `failed`, when `failure` is set.
2. `failed` with the reason `user_exists`, when a user now has the `email_key`. An invite works only
   at the first login, so it can no longer give access. Examples: an operator called `CreateUser` or
   `ChangeUserEmail`, or an IAM replica of an older version served the first login.
3. `expired`, when `expires_at` is not after now.
4. `pending`.

**Letter case.** `Email::parse` trims the value and keeps the letter case, and the unique rule of
`user.email` is case-sensitive. An admin can type `Anna@x.io` for a provider that sends
`anna@x.io`. So the invite match uses `email_key` (ASCII lower case, `COLLATE "C"` in SQL). This
work does not change the stored user emails.

**`LookupUserForMembership` changes too.** It looks for the exact email first. If there is no match,
it looks for the lower-case key and returns the user when exactly one matches. Without this, an admin
gets "a user has this email" from the invite and "no user" from the lookup for the same person.

## 7. IAM: the invite calls

A new gRPC service `InvitationService` in `contracts/proto/paigasus/iam/v1/iam.proto`, with HTTP
twins. (My call: a separate service, because an invite is its own aggregate.)

| RPC | HTTP | Permission |
|---|---|---|
| `CreateInvitation{node_prn, email, role_key}` returns the `Invitation` | `POST /v1/invitations` | § 7.1 |
| `ListInvitations{node_prn, limit, offset}` | `GET /v1/invitations?node_prn=` | `ListMemberships` at the node |
| `CancelInvitation{id}` | `DELETE /v1/invitations/{id}` | `DetachMembership` at the node |

`Invitation` has `id`, `email`, `node_prn`, `role_key`, `invited_by_prn`, `created_at`,
`expires_at`, `state` (enum: pending, expired, failed) and `failure` (enum, § 8.3).

The service authorizes each call itself, as `UserIdentityService` does. The `enforce_tenancy`
toggle does not turn the checks off. No new Cedar action is needed, because each check uses an
existing action. `CreateInvitation` and `CancelInvitation` are audit action names only, as
`LookupUserForMembership` is.

A service account can create an invite when it has the permissions, as it can call
`AttachMembership` today. The limits of its API key apply when it creates the invite. The check at
the login (§ 8.2) uses the rights of the principal.

### 7.1 `CreateInvitation`

The steps, in order:

1. Parse the node PRN, load the node, and check `AttachMembership` on the stored node.
2. Check that `role_key` is the admin or member role of the level. Then check the right to give it
   at the node, with `authorize_grant_of`.
3. For a team or project, check `AttachMembership` on the stored organization too. An invite to a
   team or project also gives the org membership that IAM requires. So a `team_admin` cannot bring
   in a person from outside the org.
4. Refuse when no issuer can accept invites (§ 8.1): `invitations-unavailable`.
5. Parse the email. Refuse more than 320 bytes, inner whitespace and control characters
   (`invalid-email`).
6. In one transaction: take the email lock (§ 8.2), refuse an email that a user has, then insert the
   row and the audit record. Lock the node row and check again that it is not archived.

**An archived node** answers `forbidden` at step 1, because the Cedar policy
`forbid-archived-writes` denies `AttachMembership` there. `AttachMembership` itself does the same
today.

Refusals and replacements:

- **A user has the email** (compared in lower case): `user-already-exists`. The admin adds that user
  directly. This answer tells the caller that the email exists. `LookupUserForMembership` tells the
  same caller the same thing, with an audit record. So this refusal also writes an audit record, in
  its own transaction. If that write fails, the answer is `store-unavailable`, as in the lookup.
- **A pending invite exists** for the email and the node: `invitation-already-exists`. To change the
  role, the admin cancels the invite and invites again. (My call.)
- **An expired or a failed invite exists:** the new invite replaces it.

### 7.2 `ListInvitations` and `CancelInvitation`

- `ListInvitations` returns the invites of exactly this node, in every state, ordered by
  `created_at`, then `id`. Paging is as in `ListMemberships`. A read writes no audit record.
- `CancelInvitation` loads the invite, checks the permission on its node, deletes the row and writes
  the audit record. An unknown id is `not-found`.
- **When the delete removes no row**, a login or another admin was faster. The answer is `not-found`
  and there is no audit record. So the admin never reads "cancelled" for an accepted invite.
- **On an archived node**, cancel answers `forbidden`, because the same Cedar policy denies
  `DetachMembership`. An invite there gives no access, and old rows go away (§ 6).

### 7.3 Capability

A new capability `iam.invitations` is on when at least one issuer can accept invites (§ 8.1). The
console shows the invite controls only when it is present.

## 8. IAM: the first login

### 8.1 Which logins can accept an invite

Two new settings on each `authn.issuers[]` entry:

- **`accept_invitations`** (optional boolean). Not set means: `true` when IAM has exactly one
  issuer, else `false`. With several issuers, the weakest one would else decide who gets an
  `org_admin` invite, and an upgrade would turn this on with no decision of the operator. (My call.)
  An issuer can accept invites only when its JIT is on too.
- **`assume_email_verified`** (boolean, default `false`). For a provider that never sends the claim.

The chart has one issuer, so it exposes only `oidc.assumeEmailVerified`.

The token validator reads `email_verified`. It keeps the claim untyped, so a wrong type does not
make the token malformed. The result is one of three values:

| Claim | Result |
|---|---|
| `true`, or the string `"true"` (some providers send a string) | verified |
| absent, and `assume_email_verified` is on | verified |
| absent, and `assume_email_verified` is off | unknown |
| every other value, also `null` | not verified |

The runbook must say that an operator sets `assume_email_verified` only for a provider where a
person cannot choose their own email. Measured so far: Keycloak access tokens carry the claim
(SMA-686). IAM has no measurement of an access token of Entra ID, Auth0 or Okta.

### 8.2 Applying the invites

**Before the transaction**, when the email is verified and the issuer can accept invites: read the
live invites for the `email_key` and decide for each one whether § 8.3 refuses it. The permission
checks read through the connection pool. So they must not run inside the transaction: logins that
hold one connection and wait for a second one can block all of IAM. IAM also reads the status of the
inviter here and refuses the invite when the inviter is missing or not active, because no Cedar
policy reads the status and an archived service account keeps its grants.

**In one transaction:**

1. Take a transaction-level advisory lock, as its own first statement. The key has the prefix
   `invitation:` before the `email_key`, as `pg_mcp_servers.rs` does. `CreateInvitation` takes the
   same lock. So an invite and a first login for one email cannot miss each other.
2. Insert the principal, the user and the external identity, as today.
3. Read the live invites again with a row lock. If there is one that the first step did not decide,
   roll back and start again. After three tries, the request fails as a backend error.
4. If the email is not verified or unknown, set `failure` on the invites and commit. The person gets
   a user without access, as today.
5. For each invite, org invites first: lock the node rows and check the status before the first
   write. Then attach the org membership if it is missing, attach the team or project membership,
   and give the role. Delete the invite.
6. Write the outbox events and the audit records that `AttachMembership` and `GrantRole` write
   today. The actor is the inviter. The audit detail also has `principal_prn`, `invitation_id` and
   `source: "invitation"`, so that a reader sees who got the access and why.
7. Commit, then bump the policy generation and wait for it. So the same request already sees the
   new role.

Rules:

- **If the issuer cannot accept invites**, IAM does not touch them. The list then shows
  `user_exists`, because the person has a user now.
- **The team or project invite gives an org membership, but no org role.** IAM needs the membership,
  and an org role would let the person read every team and project of the org. The org Members page
  shows "No role" for that person. The person reaches the team or project from the start page of the
  console. (My call.)
- **No expected case makes a statement fail**, because a failed statement aborts a Postgres
  transaction. The checks before the first write and the foreign key on `role_key` give this. So no
  savepoint is needed.
- **A backend error rolls everything back** and the request fails. The next request tries again. So
  a person never gets a user with a part of the access.
- **A lost race** between two first requests of one identity rolls back and reads the winner, as
  today. The loser also bumps the policy generation, so it does not authorize with the old policy.
- **If IAM stops between the commit and the bump**, the role works after the next time-based reload
  of the policy snapshot. `GrantRole` has the same limit today.
- **`Introspect` never provisions**, so it never applies an invite.
- **A known identity never reads invites.** The path of a normal request does not change.
- **No log line holds the email.** One line for each invite gives its id and the outcome.

**Accepted window.** The decision of the permission checks is made before the transaction. An inviter
who loses the role, or is disabled, between that decision and the commit still gives the access of the
invite. This is accepted. Every admin action of IAM authorizes before its transaction, and a decision
inside the transaction would need a second connection. The transaction reads the invites and the node
status again, but not the grants or the status of the inviter.

### 8.3 When an invite is not applied

| `failure` | Cause |
|---|---|
| `email_not_verified` | The provider says that the email is not verified. |
| `email_verification_unknown` | The provider sends no `email_verified` claim. IAM also writes a rate-limited `warn` line with the issuer, which names `assume_email_verified`. |
| `node_archived` | The node or a parent is archived. IAM checks this before the inviter, because the Cedar policy would else deny the inviter on an archived node. |
| `inviter_not_permitted` | The inviter no longer has the permissions of § 7.1, steps 1 to 3, or the inviter is missing or not active, such as an archived service account. |
| `internal` | A permanent defect of the invite, such as a role that IAM no longer knows. |
| `user_exists` | Computed only, never stored (§ 6). |

- The inviter check uses `decide_unaudited`. The normal check would record a refused attempt that
  the inviter did not make.
- A failed invite does not stop the login or the other invites. Each failure writes an audit record.
- **A failed invite never works later.** The person has a user now, so the admin adds that user
  directly. The console says so (§ 9.2).

### 8.4 An issuer with JIT off

Nothing changes. The login is refused, and the invite stays pending until it expires. The runbook
must say this for an IAM where only some issuers have JIT on.

## 9. Console (`ts/apps/iam-console`)

### 9.1 Invite from "Add a member"

The dialog and its picker stay. The exact-email lookup now ends at "No user has this email". When
the capability is present, the dialog then offers the invite:

```
Add a member
User   [ new@example.com                 ]
       No user has this email.
       (•) Invite new@example.com
Role   [ Member ▾ ]
       The person gets access at the first login. Paigasus sends no
       email, so tell them to log in. The invite expires in 14 days.
                                            [Invite]
```

- The button says "Invite" in this state. The form posts the email, not a PRN.
- The invite is offered only when the dialog has the role menu (`withRole`).
- After success, the dialog closes and the list shows the invite.
- IAM's `not-found` answer of the lookup can also mean that the node is gone. Then
  `CreateInvitation` gives the real error.
- `user-already-exists` after a miss means that the person has just logged in, or that several users
  have this email with different letter case. The text says: "A user now has this email. Search for
  the email again. If you do not find the user, ask a platform admin."
- A `team_admin` who cannot add people to the org gets `forbidden`. The text says that an
  organization admin must invite a person from outside the organization.

### 9.2 Invites on the Members page

A section "Invited" is above the member table. It is hidden when there are no invites. (My call: a
separate section, because an invite has no principal, and the sort, the paging and the last-admin
logic of the member rows all need one.)

```
Invited
Email             Role          Status
new@example.com   [Org member]  Expires 2 Jan 2027                    Cancel invite
old@example.com   [Org admin]   Expired                               Remove
bob@example.com   [Org member]  Not applied: email not verified       Remove
```

- The loader reads the invites with the memberships, up to the same cap of 1000 rows. A failed read
  shows a notice, and the member table still works.
- The search box filters the invites by email. The role filter filters them by role.
- "Cancel invite" asks for confirmation. Both actions call `CancelInvitation`, and the console shows
  them when `mayI('DetachMembership', node)` is true.
- **A failed row says what to do next:** "Add the person with 'Add a member'. Then remove this
  invite." For two failures, a special text comes before it. `node_archived` has its own text:
  - `email_not_verified`: "Someone logged in with this email, but the identity provider did not
    verify it. Make sure that it is the right person before you add them."
  - `email_verification_unknown`: "The identity provider does not say if the email is verified. An
    operator can change this in the IAM settings."
  - `node_archived`: "The organization, team or project, or one above it, was archived when the
    person logged in. Restore it first, then add the person with 'Add a member'."
- The member count on the overview does not count invites.

## 10. Security notes

- **The check is on the claim, not on the person.** An operator who trusts an issuer trusts its
  `email_verified` claim.
- **An unverified login can still take an email in IAM.** This is so today: the first login with an
  email gets the user row, and a later login of the real owner fails with `email_conflict`. Refusing
  every unverified first login is a separate decision.
- **Accepted risk (Sven, 2026-12-19):** an unverified account looks like a normal user in the
  picker, with a display name of its own choice. An admin who expects that person can add the
  account by hand. This is possible today too. But an invite makes it more likely, because the
  admin of a failed invite adds the person next. The warning of § 9.2 is on the failed row only. An
  admin of another node does not see it. The full fix stores the verified state with the user and
  shows it in the picker.

## 11. Tests

- **Unit:** the table of § 8.1 (each claim value and type), the default of `accept_invitations` with
  one and with two issuers, the order of the checks in `CreateInvitation`, and the computed state at
  the exact expiry time.
- **Postgres:** the first login with an org, a team and a project invite; several invites; each
  failure; an expired invite; a different letter case in the invite, in the lookup and after a
  failure; an archived node and an archived parent; a retired role; a backend error that leaves no
  user; two first requests at once; an invite and a first login at once; a cancel and a first login
  at once.
- **A pool with `max_connections(1)`:** the first login with an invite finishes.
- **Request level:** the first request of an invited person is already authorized. Without this test
  the generation bump could be missing and nothing would fail.
- **Both transports:** 401 with no bearer, 403 for each missing permission, also with
  `enforce_tenancy = false`.
- **Console:** the picker's invite path, the section in each state, and the page without the
  capability. One e2e spec: invite, see the row, cancel.
- **Kind cluster (if the realm allows a new user in the test):** invite, log in, see the org.

## 12. Delivery

- **One PR** for IAM, the contracts, the chart and the console. (My call.) The capability lets a new
  console work with an older IAM.
- **During a rolling update**, an old IAM replica can serve a first login and ignore the invite. So
  the release note says: invite people only after every replica has the new version.
- Update `CHANGELOG.md`, `docs/ops/RUNBOOK-chart.md` (the settings) and
  `docs/ops/RUNBOOK-observability.md` (the JIT section).
- Add the `Capability` value in `paigasus.common.v1`, the new error reasons in the error registry,
  and the chart golden files. The chart template reads the new value with `dig`, for
  `--reuse-values`.
- `buf breaking` must pass: the change only adds.

## 13. Left to the builder

The module and port names, the SQL, the wording of the error texts not given here, how the
transaction of `provision` joins the unit of work, and how the picker reports an invite to the form.
