// SPDX-License-Identifier: Apache-2.0
//
// Each page has its own tab title (SMA-1107 spec § 12). The root layout adds the app name.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { metadata as rootMetadata } from '../../app/layout';

const APP_NAME = 'Paigasus AI Gateway';
const TITLES: Readonly<Record<string, string>> = {
  '(approval)/approvals/[token]/page.tsx': 'Approval request',
  '(console)/overview/page.tsx': 'Home',
  '(console)/orgs/[org]/page.tsx': 'Organization',
  '(console)/orgs/[org]/keys/page.tsx': 'API keys',
  '(console)/orgs/[org]/models/page.tsx': 'Models · Organization',
  '(console)/orgs/[org]/playground/page.tsx': 'Playground',
  '(console)/orgs/[org]/usage/page.tsx': 'Usage',
  '(console)/orgs/[org]/spend/page.tsx': 'Spend',
  '(console)/orgs/[org]/logs/page.tsx': 'Logs',
  '(console)/orgs/[org]/logs/[record]/page.tsx': 'Request',
  '(console)/orgs/[org]/decision-trace/page.tsx': 'Decision trace',
  '(console)/orgs/[org]/teams/[team]/page.tsx': 'Team',
  '(console)/orgs/[org]/teams/[team]/models/page.tsx': 'Models · Team',
  '(console)/orgs/[org]/teams/[team]/usage/page.tsx': 'Usage · Team',
  '(console)/orgs/[org]/teams/[team]/logs/page.tsx': 'Logs · Team',
  '(console)/orgs/[org]/teams/[team]/logs/[record]/page.tsx': 'Request · Team',
  '(console)/orgs/[org]/projects/[project]/page.tsx': 'Project',
  '(console)/orgs/[org]/projects/[project]/models/page.tsx': 'Models · Project',
  '(console)/orgs/[org]/projects/[project]/usage/page.tsx': 'Usage · Project',
  '(console)/orgs/[org]/projects/[project]/logs/page.tsx': 'Logs · Project',
  '(console)/orgs/[org]/projects/[project]/logs/[record]/page.tsx': 'Request · Project',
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
