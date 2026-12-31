// SPDX-License-Identifier: Apache-2.0
//
// Each route has its own tab title (SMA-1112). A new page with no row here fails the first test.
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { metadata as rootMetadata } from '../../app/layout';

const APP_NAME = 'Paigasus IAM';

const TITLES: Readonly<Record<string, string>> = {
  '(console)/orgs/page.tsx': 'Organizations',
  '(console)/users/page.tsx': 'Users',
  '(console)/users/[user]/page.tsx': 'User',
  '(console)/roles/page.tsx': 'Roles',
  '(console)/roles/[role]/page.tsx': 'Role',
  '(console)/policies/page.tsx': 'Policies',
  '(console)/policies/detail/page.tsx': 'Policy',
  '(console)/audit/page.tsx': 'Audit',
  '(console)/dead-letters/page.tsx': 'Dead letters',
  '(console)/orgs/[org]/page.tsx': 'Organization',
  '(console)/orgs/[org]/general/page.tsx': 'General · Organization',
  '(console)/orgs/[org]/members/page.tsx': 'Members · Organization',
  '(console)/orgs/[org]/teams/page.tsx': 'Teams · Organization',
  '(console)/orgs/[org]/teams/[team]/page.tsx': 'Team',
  '(console)/orgs/[org]/teams/[team]/general/page.tsx': 'General · Team',
  '(console)/orgs/[org]/teams/[team]/members/page.tsx': 'Members · Team',
  '(console)/orgs/[org]/teams/[team]/projects/page.tsx': 'Projects · Team',
  '(console)/orgs/[org]/teams/[team]/tools/page.tsx': 'Tools · Team',
  '(console)/orgs/[org]/teams/[team]/projects/[project]/page.tsx': 'Project',
  '(console)/orgs/[org]/teams/[team]/projects/[project]/general/page.tsx': 'General · Project',
  '(console)/orgs/[org]/teams/[team]/projects/[project]/members/page.tsx': 'Members · Project',
  '(console)/orgs/[org]/teams/[team]/projects/[project]/tools/page.tsx': 'Tools · Project',
  '(invite)/invite/[token]/page.tsx': 'Invite',
};

const APP_DIR = fileURLToPath(new URL('../../app', import.meta.url));
const pages = readdirSync(APP_DIR, { recursive: true, encoding: 'utf8' })
  .filter((file) => path.basename(file) === 'page.tsx')
  .sort();

describe('tab titles', () => {
  it('lists each page', () => {
    expect(pages).toEqual([...Object.keys(TITLES), '(public)/page.tsx'].sort());
  });

  it.each(Object.entries(TITLES))('%s has the title %s', (file, title) => {
    const source = readFileSync(path.join(APP_DIR, file), 'utf8');
    expect(source).toMatch(/export const metadata: Metadata = \{/);
    expect(source).toContain(`title: '${title}'`);
    expect(source).not.toContain('generateMetadata');
  });

  it('has a template in the root layout', () => {
    expect(rootMetadata.title).toEqual({ default: APP_NAME, template: `%s · ${APP_NAME}` });
  });
});
