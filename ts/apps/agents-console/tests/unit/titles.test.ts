// SPDX-License-Identifier: Apache-2.0
//
// Each page has its own tab title, and the root layout adds the name of the console (SMA-1114). The
// titles are static: there is no generateMetadata, because a title with an object name needs a call.
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { metadata as rootMetadata } from '../../app/layout';

const APP_NAME = 'Paigasus Agents';
const APP_DIR = fileURLToPath(new URL('../../app', import.meta.url));

const TITLES: Readonly<Record<string, string>> = {
  '(console)/overview/page.tsx': 'Home',
  '(console)/orgs/[org]/page.tsx': 'Organization',
  '(console)/orgs/[org]/agents/page.tsx': 'Agents',
  '(console)/orgs/[org]/agents/new/page.tsx': 'Create agent',
  '(console)/orgs/[org]/agents/[agent]/page.tsx': 'Agent',
  '(console)/orgs/[org]/agents/external/new/page.tsx': 'Register external agent',
  '(console)/orgs/[org]/agents/external/[agent]/page.tsx': 'External agent',
  '(console)/orgs/[org]/agents/external/[agent]/call/page.tsx': 'Call external agent',
  '(console)/orgs/[org]/agents/external/[agent]/edit/page.tsx': 'Edit external agent',
  '(console)/orgs/[org]/inboxes/page.tsx': 'Inboxes',
  '(console)/orgs/[org]/inboxes/[inbox]/page.tsx': 'Inbox',
  '(console)/orgs/[org]/inboxes/[inbox]/events/[event]/page.tsx': 'Event',
  '(console)/orgs/[org]/approvals/page.tsx': 'Approvals',
};

const pages = readdirSync(APP_DIR, { recursive: true, encoding: 'utf8' })
  .filter((file) => path.basename(file) === 'page.tsx')
  .sort();

describe('the tab titles', () => {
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
