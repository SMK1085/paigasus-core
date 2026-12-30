// SPDX-License-Identifier: Apache-2.0
//
// The access card of an external agent (SMA-1073): give the role `agent_user` at one agent and remove it,
// against the fake IAM and the fake host. These tests prove the mounted wiring: the search in the dialog,
// the refresh after a change, the focus and the messages.
import type { Locator, Page } from '@playwright/test';
import { agentUser, type FakeGrant } from '../support/fake-agent-access';
import { expect, test, type Harness } from './support/harness';
import { signIn } from './support/login';
import { AGENTS_PATH } from './support/ops-page';
import { isServerAction } from './support/server-action';
import { agentPrn, ANN, BOB, BUILD_BOT_PRN, EXTERNAL_AGENT_ID, ORG_PRN } from './support/world';

const AGENT_PATH = `${AGENTS_PATH}/external/${EXTERNAL_AGENT_ID}`;
const AGENT_PRN = agentPrn(EXTERNAL_AGENT_ID);
const HIDDEN_TEXT = 'IAM-MESSAGE-4711';

const card = (page: Page): Locator => page.getByTestId('external-agent-access');
const row = (page: Page, text: string): Locator => page.getByTestId('access-row').filter({ hasText: text });
const dialog = (page: Page): Locator => page.getByTestId('access-confirm');
const message = (page: Page): Locator => page.getByTestId('access-message');
const toasts = (page: Page): Locator => page.getByTestId('toast-region');
const inDialog = (page: Page, name: string): Locator => dialog(page).getByRole('button', { name, exact: true });
const writes = (harness: Harness, method: 'authz.grantRole' | 'authz.revokeRole'): unknown[] => harness.iam.callsTo(method).map((call) => call.request);

test.beforeEach(({ harness }) => {
  // The call list of the fake IAM belongs to the worker.
  harness.iam.calls.length = 0;
});

async function choosePerson(page: Page, text: string, option: string): Promise<void> {
  await dialog(page).getByRole('combobox').fill(text);
  await page.getByRole('option', { name: option }).click();
  await expect(dialog(page).getByRole('combobox')).toHaveValue(option);
}

test('an admin gives a person access, gives a service account access, and removes the person', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await expect(card(page)).toContainText('Nobody has the role Agent user for this agent.');
  await page.getByTestId('access-give').click();
  await expect(dialog(page).getByRole('radio', { name: 'A person of this organization' })).toBeFocused();
  await choosePerson(page, 'ann', 'Ann Lee <ann@example.test>');
  await inDialog(page, 'Give access').click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(toasts(page)).toContainText('has access to this agent.');
  await expect(row(page, ANN.email)).toContainText('This agent');
  await expect(page.getByTestId('access-give')).toBeFocused();
  expect(writes(harness, 'authz.grantRole')).toMatchObject([{ principalPrn: ANN.prn, roleKey: 'agent_user', scopePrn: AGENT_PRN }]);

  await page.getByTestId('access-give').click();
  await dialog(page).getByRole('radio', { name: 'A service account of this organization' }).check();
  await expect(dialog(page).getByRole('combobox', { name: 'Service account' })).toHaveValue(BUILD_BOT_PRN);
  await inDialog(page, 'Give access').click();
  await expect(row(page, 'build-bot')).toContainText('Service account');

  // Cancel makes no call and gives the focus back.
  await row(page, ANN.email).getByTestId('access-remove').click();
  await expect(dialog(page)).toContainText(ANN.email);
  await expect(inDialog(page, 'Cancel')).toBeFocused();
  await inDialog(page, 'Cancel').click();
  await expect(row(page, ANN.email).getByTestId('access-remove')).toBeFocused();
  expect(writes(harness, 'authz.revokeRole')).toEqual([]);

  await row(page, ANN.email).getByTestId('access-remove').click();
  await inDialog(page, 'Remove access').click();
  await expect(row(page, ANN.email)).toHaveCount(0);
  await expect(row(page, 'build-bot')).toHaveCount(1);
  await expect(card(page).getByRole('heading', { name: 'Who can call this agent' })).toBeFocused();
  await expect(message(page)).toBeEmpty();
});

test('a second grant for the same person changes nothing, and says so', async ({ page, harness }) => {
  harness.useWorld({ access: { grants: [agentUser(1, ANN.prn, AGENT_PRN)] } });
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('access-give').click();
  await choosePerson(page, 'lee', 'Ann Lee <ann@example.test>');
  await inDialog(page, 'Give access').click();
  await expect(toasts(page)).toContainText('already had access to this agent. Nothing is changed.');
  expect(writes(harness, 'authz.grantRole')).toEqual([]);
});

test('with the setting off in IAM, the dialog names the setting and nothing changes', async ({ page, harness }) => {
  harness.useWorld({ access: { enabled: false } });
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('access-give').click();
  await choosePerson(page, 'ann', 'Ann Lee <ann@example.test>');
  await inDialog(page, 'Give access').click();
  await expect(dialog(page).getByRole('alert')).toContainText('Nothing is changed. Access to one agent is turned off in IAM.');
  await expect(dialog(page).getByRole('alert')).toContainText('authz.agent_grants_enabled');
  await expect(toasts(page)).toBeEmpty();
  expect(await page.content()).not.toContain(HIDDEN_TEXT);
  await inDialog(page, 'Cancel').click();
  await expect(card(page)).toContainText('Nobody has the role Agent user for this agent.');
});

test('a removal says that the role at the organization still gives access', async ({ page, harness }) => {
  harness.useWorld({ access: { grants: [agentUser(1, ANN.prn, AGENT_PRN), agentUser(2, ANN.prn, ORG_PRN), agentUser(3, BOB.prn, ORG_PRN)] } });
  await signIn(page, harness, AGENT_PATH);
  await expect(row(page, ANN.email)).toContainText('This agent and organization');
  await expect(row(page, BOB.email).getByTestId('access-remove')).toHaveCount(0);
  // This stack has no IAM console, so there is no link. The text says where the role is.
  await expect(card(page).getByRole('link')).toHaveCount(0);
  await expect(card(page)).toContainText('You change that role in the IAM console, on the Members page of the organization.');
  await row(page, ANN.email).getByTestId('access-remove').click();
  await expect(page.getByTestId('access-revoke-warning')).toContainText('it can still call this agent after the removal');
  await inDialog(page, 'Remove access').click();
  await expect(message(page)).toContainText('can still call this agent, because of the role Agent user at the organization.');
  // The row stays through the refresh, with the other scope only, and so does the message.
  await expect(row(page, ANN.email).getByTestId('access-remove')).toHaveCount(0);
  await expect(row(page, ANN.email)).toContainText('Organization');
  await expect(message(page)).toContainText('can still call this agent');
});

for (const lost of ['IAM', 'the browser'] as const) {
  test(`a removal whose answer ${lost} lost is not a success, and the page then shows the real state`, async ({ page, harness }) => {
    harness.useWorld({ access: { grants: [agentUser(1, ANN.prn, AGENT_PRN)], ...(lost === 'IAM' ? { loseAnswer: 'revoke' as const } : {}) } });
    await signIn(page, harness, AGENT_PATH);
    if (lost === 'the browser') {
      await page.route('**/*', async (route) => {
        if (!isServerAction(route.request())) return route.fallback();
        // The server does the write, and then the connection breaks.
        await route.fetch();
        return route.abort();
      });
    }
    await row(page, ANN.email).getByTestId('access-remove').click();
    await inDialog(page, 'Remove access').click();
    await expect(dialog(page).getByRole('alert')).toContainText('The change may be complete.');
    await expect(toasts(page)).toBeEmpty();
    await inDialog(page, 'Cancel').click();
    await expect(row(page, ANN.email)).toHaveCount(0);
    expect(await page.content()).not.toContain(HIDDEN_TEXT);
  });
}

test('a user with no right to change roles sees the list with no control', async ({ page, harness }) => {
  harness.useWorld({ access: { mayWrite: false, grants: [agentUser(1, ANN.prn, AGENT_PRN)] } });
  await signIn(page, harness, AGENT_PATH);
  await expect(row(page, ANN.email)).toHaveCount(1);
  await expect(page.getByTestId('access-give')).toHaveCount(0);
  await expect(page.getByTestId('access-remove')).toHaveCount(0);
});

test('an agent that another admin archives gets no grant, and the page shows its state', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('access-give').click();
  await choosePerson(page, 'ann', 'Ann Lee <ann@example.test>');
  harness.useWorld({ externalArchived: true });
  await inDialog(page, 'Give access').click();
  await expect(dialog(page).getByRole('alert')).toContainText('This agent is archived, so you cannot give access to it.');
  await inDialog(page, 'Cancel').click();
  await expect(card(page)).toContainText('This agent is archived, so nobody can call it.');
  await expect(page.getByTestId('access-give')).toHaveCount(0);
  await expect(message(page)).toHaveText('This agent is archived. No access is given.');
  await expect(message(page)).toBeFocused();
  expect(writes(harness, 'authz.grantRole')).toEqual([]);
});

test('a long list has pages and a filter', async ({ page, harness }) => {
  const people = Array.from({ length: 120 }, (_, index) => {
    const id = String(index).padStart(3, '0');
    return { prn: `prn:pgs:iam:::principal/0190a1e5-0000-7000-9000-000000000${id}`, email: `user-${id}@example.test`, displayName: `User ${id}` };
  });
  const grants: FakeGrant[] = people.map((person, index) => agentUser(index, person.prn, AGENT_PRN));
  harness.useWorld({ access: { people, grants } });
  await signIn(page, harness, AGENT_PATH);
  await expect(page.getByTestId('access-row')).toHaveCount(50);
  await card(page).getByRole('searchbox', { name: 'Filter by name or PRN' }).fill('user-117');
  await expect(page.getByTestId('access-row')).toHaveCount(1);
  await page.getByTestId('access-remove').click();
  await inDialog(page, 'Remove access').click();
  await expect(toasts(page)).toContainText('user-117@example.test');
  expect(writes(harness, 'authz.revokeRole')).toEqual([expect.objectContaining({ id: grants[117]?.id })]);
});

test('the mouse wheel scrolls a long list of search results in the dialog', async ({ page, harness }) => {
  const people = Array.from({ length: 20 }, (_, index) => {
    const id = String(index).padStart(2, '0');
    return { prn: `prn:pgs:iam:::principal/0190a1e5-0000-7000-9000-0000000000${id}`, email: `user-${id}@example.test`, displayName: `User ${id}` };
  });
  harness.useWorld({ access: { people } });
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('access-give').click();
  await dialog(page).getByRole('combobox').fill('user');
  await expect(page.getByRole('option')).toHaveCount(20);
  const last = page.getByRole('option', { name: 'User 19' });
  await expect(last).not.toBeInViewport();
  await page.getByRole('option').first().hover();
  await page.mouse.wheel(0, 2000);
  await expect(last).toBeInViewport();
});
