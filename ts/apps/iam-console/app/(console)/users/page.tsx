// SPDX-License-Identifier: Apache-2.0
//
// /iam/users (SMA-928): the Root-only user directory. The nav entry is the affordance and mayI()
// hides it; a typed URL is a user action, and IAM answers it. Hrefs are full paths, as for /iam/audit.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { ConsolePage } from '@paigasus/app-shell';
import { Button, PageHeader, SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { PageError } from '../../_components/page-error';
import { iamClients } from '../../../lib/console';
import { listHref, MAX_SEARCH_TEXT, parseCursor, parseSearchText } from '../../../lib/paging';
import { personName } from '../../../lib/person-name';
import { userHref } from '../../../lib/users';
import { loadUsersPage } from './load';
import { usersTable, type UserTableRow } from './users-table';

export const metadata: Metadata = { title: 'Users' };

type Props = { searchParams: Promise<Record<string, string | string[] | undefined>> };

const PATH = '/iam/users';

export default async function UsersPage({ searchParams }: Props): Promise<ReactElement> {
  const query = await searchParams;
  // Both values are checked BEFORE the clients are built: a value the console refuses never becomes an IAM call.
  const text = parseSearchText(query.q);
  if (!text.ok) return <PageError error={text.error} />;
  const cursor = parseCursor(query.cursor);
  if (!cursor.ok) return <PageError error={cursor.error} />;

  const clients = await iamClients();
  const data = await loadUsersPage({ users: clients.users }, { text: text.text, cursor: cursor.cursor });
  if (!data.ok) return <PageError error={data.error} />;
  const { users, nextCursor } = data.value;

  // Each field of a row goes to the browser, so the row is built field by field.
  const rows = users.map((user): UserTableRow => ({ prn: user.prn, href: userHref(user.prn), name: personName(user, user.prn), email: user.email, status: user.status }));

  return (
    <ConsolePage crumbs={[{ label: 'Users' }]} className="gap-6" header={<PageHeader title="Users" />}>
      <SectionCard title="User directory">
        <div className="flex flex-col gap-3">
          <form method="get" action={PATH} role="search" className="flex gap-2">
            <input
              name="q"
              type="search"
              defaultValue={text.text}
              maxLength={MAX_SEARCH_TEXT}
              aria-label="Search users"
              placeholder="Name or email"
              className="w-80 rounded border px-2 py-1 text-sm"
            />
            <Button type="submit" variant="secondary">
              Search
            </Button>
          </form>
          <DataTable
            table={usersTable}
            rows={rows}
            label="User directory"
            mode={{
              kind: 'server',
              pager: {
                label: 'User pages',
                previousHref: cursor.cursor === '' ? null : listHref(PATH, { q: text.text }),
                previousLabel: 'First page',
                nextHref: nextCursor === null ? null : listHref(PATH, { q: text.text, cursor: nextCursor }),
              },
            }}
            empty={{ title: 'No users found' }}
          />
        </div>
      </SectionCard>
    </ConsolePage>
  );
}
