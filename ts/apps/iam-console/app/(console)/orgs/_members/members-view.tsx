// SPDX-License-Identifier: Apache-2.0
//
// The members view of a node page (SMA-931 spec § 7.2). A SERVER component: it passes the Server Actions
// to the client dialogs as props. It renders only from a loaded `MembersPageView`.
import type { ReactElement } from 'react';
import { Button, SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { listHref, MAX_SEARCH_TEXT, PAGE_SIZE } from '../../../../lib/paging';
import { userHref } from '../../../../lib/users';
import { addMemberAction, cancelInviteAction, editRolesAction, inviteMemberAction, lookupUserAction, removeMemberAction, renewLinkAction, searchUsersAction } from '../actions';
import type { MemberRowView, MembersPageView } from './load';
import { AddMemberDialog } from './add-member-dialog';
import { InviteDialog } from './invite-dialog';
import { InvitedSection } from './invited-section';
import { membersTable, type MemberTableRow } from './members-table';
import { RemoveMemberDialog } from './remove-member';
import { RoleSaveFailures } from './role-save-failures';
import { MEMBERS_COPY, displayName, roleLabel, userStatusLabel } from './roles';

// The value `parseRoleFilter` reads as "no role". A `__none__` value is refused by the parser (role keys start with a letter).
const NO_ROLE = 'none';
const FIELD_CLASS = 'border-input bg-background text-foreground h-9 border px-3 text-sm rounded-pgs';

function roleParam(role: MembersPageView['query']['role']): string {
  return role.kind === 'role' ? role.roleKey : role.kind === 'none' ? NO_ROLE : '';
}

function emailCell(row: MemberRowView): string {
  if (row.kind === 'service-account') return MEMBERS_COPY.serviceAccount;
  if (row.user?.kind === 'found') return row.user.user.email;
  return row.user?.kind === 'unknown' ? MEMBERS_COPY.unknownUser : '';
}

// Each field of a row goes to the browser, so the row is built field by field.
function toMemberTableRow(row: MemberRowView, canSearchAll: boolean): MemberTableRow {
  const found = row.user?.kind === 'found' ? row.user.user : null;
  return {
    principalPrn: row.principalPrn,
    name: displayName(row),
    // The user page answers only a caller who can search all users, and only for a user (SMA-1118). A
    // service account also has a principal PRN, so the kind of the row decides, not the PRN.
    href: canSearchAll && found !== null ? userHref(row.principalPrn) : null,
    statusLabel: found === null ? null : userStatusLabel(found.status),
    email: emailCell(row),
    roleKeys: row.grants.map((grant) => grant.roleKey),
    menu: row.actions.editRoles || row.actions.remove ? row : null,
  };
}

export function MembersView({ view }: { readonly view: MembersPageView }): ReactElement {
  const { node, query, notices } = view;
  const rolesKnown = !notices.rolesUnavailable;
  const noticeTexts: string[] = [];
  if (notices.truncated) noticeTexts.push(MEMBERS_COPY.truncated);
  if (notices.rolesUnavailable) noticeTexts.push(MEMBERS_COPY.rolesUnavailable);
  if (notices.namesUnavailable) noticeTexts.push(MEMBERS_COPY.namesUnavailable);
  const roleValue = roleParam(query.role);
  const hrefFor = (offset: number): string => listHref(node.path, { q: query.q, role: roleValue, offset });
  const previousHref = view.offset > 0 ? hrefFor(Math.max(0, view.offset - PAGE_SIZE)) : null;
  const nextHref = view.nextOffset === null ? null : hrefFor(view.nextOffset);
  const dialog = view.add.allowed ? (
    view.add.invite ? (
      <InviteDialog
        nodePrn={node.prn}
        level={view.level}
        invite={inviteMemberAction}
        orgPicker={view.add.orgPicker ? { add: addMemberAction, search: searchUsersAction, lookup: lookupUserAction } : null}
      />
    ) : (
      <AddMemberDialog
        nodePrn={node.prn}
        level={view.level}
        withRole={view.add.withRole}
        canSearchAll={view.canSearchAll}
        action={addMemberAction}
        search={searchUsersAction}
        lookup={lookupUserAction}
      />
    )
  ) : undefined;
  return (
    <SectionCard title="Members" actions={dialog}>
      <div className="flex flex-col gap-3">
        <form role="search" method="get" action={node.path} className="flex flex-wrap items-end gap-2">
          <input type="search" name="q" aria-label="Search members" placeholder="Search by name or email" defaultValue={query.q} maxLength={MAX_SEARCH_TEXT} className={FIELD_CLASS} />
          {rolesKnown ? (
            <label className="flex items-center gap-2 text-sm">
              Role
              <select name="role" defaultValue={roleValue} className={FIELD_CLASS}>
                <option value="">All</option>
                {view.roleChoices.map((key) => (
                  <option key={key} value={key}>
                    {roleLabel(key)}
                  </option>
                ))}
                <option value={NO_ROLE}>No role</option>
              </select>
            </label>
          ) : null}
          <Button type="submit">Search</Button>
        </form>
        <div className="flex flex-col gap-1">
          {noticeTexts.map((text) => (
            <p key={text} role="status" className="text-muted-foreground text-sm">
              {text}
            </p>
          ))}
        </div>
        {/* Always mounted when IAM has the capability: its cancel state must outlive the row that the refresh removes. */}
        <InvitedSection invites={view.invites} cancel={cancelInviteAction} renew={renewLinkAction} />
        {/* Outside the rows and always mounted: the error of a save must outlive its row. */}
        <RoleSaveFailures>
          <RemoveMemberDialog node={{ prn: node.prn, name: node.name, level: node.level }} remove={removeMemberAction}>
            <DataTable
              table={membersTable}
              rows={view.rows.map((row) => toMemberTableRow(row, view.canSearchAll))}
              label="Members"
              context={{ node: { prn: node.prn, name: node.name, level: node.level }, rolesKnown, editRoles: editRolesAction }}
              mode={{ kind: 'server', pager: { label: 'Member pages', previousHref, nextHref } }}
              empty={{ title: view.total === 0 ? MEMBERS_COPY.noMembers : MEMBERS_COPY.noMatch }}
            />
          </RemoveMemberDialog>
        </RoleSaveFailures>
      </div>
    </SectionCard>
  );
}
