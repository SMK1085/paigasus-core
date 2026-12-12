// SPDX-License-Identifier: Apache-2.0
//
// /iam/users (SMA-928): the Root-only user directory. The nav entry is the affordance and mayI()
// hides it; a typed URL is a user action, and IAM answers it. Hrefs are full paths, as for /iam/audit.
import type { ReactElement } from 'react';
import { Breadcrumbs } from '@paigasus/app-shell';
import { EmptyState, Pager, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { PageError } from '../../_components/page-error';
import { iamClients } from '../../../lib/console';
import { listHref, MAX_SEARCH_TEXT, parseCursor, parseSearchText } from '../../../lib/paging';
import { loadUsersPage } from './load';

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

  return (
    <div className="flex flex-col gap-6 p-6">
      <Breadcrumbs items={[{ label: 'Users' }]} />
      <h1 className="text-2xl font-semibold">Users</h1>
      <form method="get" action={PATH} role="search" className="flex gap-2">
        <input name="q" type="search" defaultValue={text.text} maxLength={MAX_SEARCH_TEXT} aria-label="Search users" placeholder="Name or email" className="w-80 rounded border px-2 py-1 text-sm" />
        <button type="submit" className="rounded border px-3 py-1 text-sm">
          Search
        </button>
      </form>
      {users.length === 0 ? (
        <EmptyState title="No users found" />
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead>Email</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>PRN</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {users.map((user) => (
              <TableRow key={user.prn}>
                <TableCell>{user.displayName}</TableCell>
                <TableCell>{user.email}</TableCell>
                <TableCell>{user.status}</TableCell>
                <TableCell>
                  <code className="text-xs">{user.prn}</code>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      <Pager
        label="User pages"
        previousHref={cursor.cursor === '' ? null : listHref(PATH, { q: text.text })}
        previousLabel="First page"
        nextHref={nextCursor === null ? null : listHref(PATH, { q: text.text, cursor: nextCursor })}
      />
    </div>
  );
}
