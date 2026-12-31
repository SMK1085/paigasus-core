// SPDX-License-Identifier: Apache-2.0
//
// Each table that SMA-1137 moved, and each table of the policies page (SMA-1119), hydrates in the production build. The server page passes a
// column definition from a client module to the table. `pageerror` sees a hydration error, which React
// sends to `reportError`, and an uncaught error. `console` sees only a `console.error` call, for
// example an error that an error boundary catches.
import { waitForHydration, signIn } from './support/login';
import { expect, test } from './support/harness';
import { AUDIT_ACTION, DEAD_LETTER_A_ID, DEAD_LETTERS_DESCRIPTOR, ORG_ID, ORG_NAME, PRINCIPAL_PRN, PROJECT_NAME, TEAM_ID, TEAM_NAME, worldHandlers } from './support/world';

const USER = { prn: PRINCIPAL_PRN, email: 'e2e-user@paigasus.test', displayName: 'E2E User', status: 'active' };
const ROOT = 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000';
const ORG = `/iam/orgs/${ORG_ID}`;
const CAPTION = 'Newest events first. With a parked-time filter set, an event with no parked time is not listed.';

/** Each page, with the accessible name of each table on it and the text of one known cell. */
const PAGES: readonly { readonly path: string; readonly tables: readonly (readonly [name: string, cell: string])[] }[] = [
  { path: '/iam/dead-letters', tables: [[CAPTION, DEAD_LETTER_A_ID]] },
  { path: '/iam/audit', tables: [['Entries', AUDIT_ACTION]] },
  { path: '/iam/users', tables: [['User directory', USER.displayName]] },
  { path: `${ORG}/members`, tables: [['Members', USER.displayName]] },
  { path: `${ORG}/teams`, tables: [['Teams', TEAM_NAME]] },
  { path: `${ORG}/teams/${TEAM_ID}/projects`, tables: [['Projects', PROJECT_NAME]] },
  { path: '/iam/roles', tables: [['System roles', 'Org admin']] },
  {
    path: '/iam/policies',
    tables: [
      ['Custom policies', 'Stop the link writes.'],
      ['System policies', 'Forbid every write action on an archived resource.'],
    ],
  },
  { path: '/iam/roles/platform_admin', tables: [['Who has this role', USER.displayName]] },
  {
    path: `/iam/users/${PRINCIPAL_PRN.slice(PRINCIPAL_PRN.lastIndexOf('/') + 1)}`,
    tables: [
      ['External identities', 'https://idp.paigasus.test'],
      ['Memberships', ORG_NAME],
    ],
  },
];

test('R32: each table that SMA-1137 moved hydrates with no error, and the roles page sends no policy text (SMA-1137)', async ({ page, harness }) => {
  const grantsOfTheWorld = worldHandlers()['authz.listRoleGrants'];
  if (grantsOfTheWorld === undefined) throw new Error('the world has no listRoleGrants handler');
  harness.useWorld({
    descriptor: DEAD_LETTERS_DESCRIPTOR,
    overrides: {
      'users.searchUsers': () => ({ users: [USER] }),
      'authz.listRoleGrants': (request, context) =>
        request.roleKey === 'platform_admin' && request.scopePrn === ROOT
          ? { grants: [{ id: '0190a1d4-0000-7000-8000-0000000000f9', principalPrn: PRINCIPAL_PRN, roleKey: 'platform_admin', scopePrn: ROOT }] }
          : grantsOfTheWorld(request, context),
    },
  });
  await signIn(page, harness);
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(`${page.url()}: ${message.text()}`);
  });
  page.on('pageerror', (error) => errors.push(`${page.url()}: ${error.message}`));

  for (const { path, tables } of PAGES) {
    const response = await page.goto(harness.url(path));
    expect(response?.status(), path).toBe(200);
    // The document holds the payload of the page too, not only the HTML that shows.
    if (path === '/iam/roles') expect(await response?.text()).not.toContain('permit(');
    if (path === '/iam/policies') expect(await response?.text()).not.toMatch(/(permit|forbid)\(/);
    await waitForHydration(page);
    for (const [name, cell] of tables) {
      await expect(page.getByRole('table', { name, exact: true }).getByRole('cell', { name: cell, exact: true }), `${path}: ${name}`).toBeVisible();
    }
  }
  expect(errors).toEqual([]);
});
