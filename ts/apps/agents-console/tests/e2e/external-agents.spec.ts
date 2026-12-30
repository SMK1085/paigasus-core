// SPDX-License-Identifier: Apache-2.0
//
// The external agents (SMA-1041): register, edit, disable, enable and archive, against the fake IAM and
// the fake host. This app has no jsdom, so these tests are the only proof of the mounted wiring: the
// locks, the focus, the dialogs and the one refresh after a change. agent-setup.spec.ts explains
// `clickTwice`.
import { Code } from '@connectrpc/connect';
import { agentsError } from '@paigasus/console-core/testing';
import type { Locator, Page } from '@playwright/test';
import { disabledAtFirstText } from './support/first-show';
import { expect, test, type Harness } from './support/harness';
import { signIn } from './support/login';
import { AGENTS_PATH } from './support/ops-page';
import { agentPrn, EXTERNAL_AGENT_ID, EXTERNAL_AGENT_LABEL, EXTERNAL_AGENT_URL, NEW_EXTERNAL_AGENT_ID, ORG_NAME, ORG_PRN } from './support/world';

const NEW_PATH = `${AGENTS_PATH}/external/new`;
const AGENT_PATH = `${AGENTS_PATH}/external/${EXTERNAL_AGENT_ID}`;
const NEW_AGENT_PATH = `${AGENTS_PATH}/external/${NEW_EXTERNAL_AGENT_ID}`;

const requests = (harness: Harness, method: string): Record<string, unknown>[] =>
  harness.agents.externalCalls.filter((call) => call.method === method).map((call) => call.request as Record<string, unknown>);
const table = (page: Page): Locator => page.getByTestId('external-agent-table');
const message = (page: Page): Locator => page.getByTestId('external-agent-change-message');
const confirm = (page: Page): Locator => page.getByRole('alertdialog').getByRole('button', { name: /^(Enable|Disable|Archive)$/ });
const toasts = (page: Page): Locator => page.getByTestId('toast-region');
const submit = (page: Page): Locator => page.getByRole('button', { name: 'Register agent' });
const refuse = (): never => {
  throw agentsError(Code.PermissionDenied, 'forbidden');
};
const DIALOG_CANCEL = { alert: '[role="alertdialog"] [role="alert"]', button: '[role="alertdialog"] button', name: 'Cancel' } as const;

async function clickTwice(button: Locator): Promise<void> {
  await expect(button).toBeEnabled();
  await button.evaluate((element: HTMLElement) => {
    element.click();
    element.click();
  });
}

test('an admin registers an agent, disables it, enables it and archives it', async ({ page, harness }) => {
  await signIn(page, harness, AGENTS_PATH);
  await page.getByRole('link', { name: 'Register external agent' }).click();
  await page.waitForURL(harness.url(NEW_PATH));

  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/team-a/ag-ui');
  await page.getByLabel('Description (optional)').fill('Watches prices.');
  const interactive = page.getByRole('checkbox', { name: 'Interactive: a live call through the gateway' });
  await expect(interactive).not.toBeChecked();
  await interactive.check();
  await clickTwice(submit(page));

  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  await expect(toasts(page)).toContainText('External agent registered.');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('price-watch');
  expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(1);
  expect(requests(harness, 'RegisterExternalAgent')[0]).toMatchObject({ orgPrn: ORG_PRN, label: 'price-watch', url: 'https://prices.example.com/team-a/ag-ui', entryPaths: [1] });
  await expect(page.getByTestId('external-agent-route')).toHaveText('/agents/price-watch/ag-ui');
  await expect(page.getByTestId('bind-inbox')).toHaveCount(0);

  // Disable: the text says what a disable does not do. One call for two clicks, with no version.
  await page.getByTestId('external-agent-disable').click();
  await expect(page.getByRole('alertdialog')).toContainText('It does not stop a tool that runs now.');
  await expect(page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' })).toBeFocused();
  await clickTwice(confirm(page));
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(toasts(page)).toContainText('The agent is disabled.');
  // The button of the next change has the focus.
  await expect(page.getByTestId('external-agent-enable')).toBeFocused();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Disabled');
  expect(requests(harness, 'SetExternalAgentEnabled')).toHaveLength(1);
  expect(requests(harness, 'SetExternalAgentEnabled')[0]).toMatchObject({ agentPrn: agentPrn(NEW_EXTERNAL_AGENT_ID), enabled: false });
  expect(requests(harness, 'SetExternalAgentEnabled')[0]?.['version']).toBeUndefined();

  // Enable: with the version that the refresh read.
  await page.getByTestId('external-agent-enable').click();
  await confirm(page).click();
  await expect(toasts(page)).toContainText('The agent is enabled.');
  await expect(page.getByTestId('external-agent-state')).toHaveText('Enabled');
  expect(requests(harness, 'SetExternalAgentEnabled')[1]).toMatchObject({ enabled: true, version: 2n });

  // Archive: Cancel makes no call and gives the focus back. After the archive no control is left.
  await page.getByTestId('external-agent-archive').click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expect(page.getByTestId('external-agent-archive')).toBeFocused();
  expect(requests(harness, 'ArchiveExternalAgent')).toHaveLength(0);
  await page.getByTestId('external-agent-archive').click();
  await confirm(page).click();
  await expect(toasts(page)).toContainText('The agent is archived.');
  await expect(page.getByTestId('external-agent-registration').getByRole('heading', { name: 'Registration' })).toBeFocused();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Archived');
  await expect(page.getByTestId('external-agent-archive')).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Edit' })).toHaveCount(0);

  // The list: the archived agent shows only with the filter, and no address has a path.
  await page.goto(harness.url(AGENTS_PATH));
  await expect(table(page)).toContainText(EXTERNAL_AGENT_LABEL);
  await expect(table(page)).not.toContainText('price-watch');
  await page.goto(harness.url(`${AGENTS_PATH}?archived=1`));
  await expect(table(page).locator('tr', { hasText: 'price-watch' })).toContainText('https://prices.example.com');
  await expect(table(page)).not.toContainText('team-a');
  await expect(table(page)).not.toContainText('private-name');
});

test('a refused address and a taken label show at their fields, and the typed values stay', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Label').fill('agent-01');
  // The console cannot see this mistake: the host refuses it.
  await page.getByLabel('URL').fill('https://user:pw@prices.example.com/run');
  await submit(page).click();
  await expect(page.getByLabel('URL')).toBeFocused();
  await expect(page.getByLabel('URL')).toHaveAccessibleDescription(/Enter an http or https address/);
  await expect(page.getByLabel('Label')).toHaveValue('agent-01');

  // A hosted agent has this name.
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await submit(page).click();
  await expect(page.getByLabel('Label')).toBeFocused();
  await expect(page.getByLabel('Label')).toHaveAccessibleDescription(/An active agent of this organization, hosted or external, has this name\./);
  await page.getByLabel('Label').fill('agent-01b');
  await expect(page.getByLabel('Label')).not.toHaveAttribute('aria-invalid', 'true');
  await submit(page).click();
  await page.waitForURL(harness.url(NEW_AGENT_PATH));
});

test('an edit sends only the changed field, and an old version shows the reason', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await page.getByRole('link', { name: 'Edit' }).click();
  await page.waitForURL(harness.url(`${AGENT_PATH}/edit`));
  await expect(page.getByLabel('URL')).toHaveValue(EXTERNAL_AGENT_URL);
  await page.getByLabel('Description (optional)').fill('Plans a long trip.');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect(toasts(page)).toContainText('External agent saved.');
  await expect(page.getByTestId('external-agent-registration')).toContainText('Plans a long trip.');
  const [sent] = requests(harness, 'UpdateExternalAgent');
  expect(sent).toMatchObject({ version: 1n, description: 'Plans a long trip.' });
  expect(sent?.['url']).toBeUndefined();
  expect(sent?.['healthPath']).toBeUndefined();

  // Back does not open the form with the old values and the old version, and no page shows the old text.
  await page.goBack();
  await expect(page).toHaveURL(harness.url(AGENT_PATH));
  await expect(page.getByTestId('external-agent-registration')).toContainText('Plans a long trip.');

  // A second admin changes the agent while this form is open. The new world starts again at version 1.
  await page.goto(harness.url(`${AGENT_PATH}/edit`));
  harness.useWorld();
  await page.getByLabel('Description (optional)').fill('Plans no trip.');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.locator('#external-agent-message')).toContainText('The agent changed after this page loaded.');
  await expect(page.getByLabel('Description (optional)')).toHaveValue('Plans no trip.');
});

test('a user with only ReadAgents sees no path of the address and no control', async ({ page, harness }) => {
  harness.useWorld({ externalReadOnly: true });
  await signIn(page, harness, AGENT_PATH);
  await expect(page.getByTestId('external-agent-url')).toContainText('https://travel.example.com');
  const html = await page.content();
  expect(html).not.toContain('private-name');
  for (const change of ['enable', 'disable', 'archive']) await expect(page.getByTestId(`external-agent-${change}`)).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Edit' })).toHaveCount(0);
  const edit = await page.goto(harness.url(`${AGENT_PATH}/edit`));
  expect(edit?.status()).toBe(403);
});

test('a user with only ManageExternalAgents finds the register form from the start page, and sees the new agent', async ({ page, harness }) => {
  harness.useWorld({ rights: 'registrar' });
  await signIn(page, harness, '/agents/overview');
  await page.getByTestId('your-organizations').getByRole('link', { name: ORG_NAME }).click();
  await expect(page.getByTestId('stat-agents')).toContainText('No access');
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Agents', exact: true }).click();
  await page.waitForURL(harness.url(AGENTS_PATH));
  await expect(page.getByTestId('agents-section')).toContainText('You do not have access');
  await expect(table(page)).toContainText(EXTERNAL_AGENT_LABEL);

  await page.getByRole('link', { name: 'Register external agent' }).click();
  await page.waitForURL(harness.url(NEW_PATH));
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await submit(page).click();
  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  await expect(page.getByTestId('external-agent-url')).toContainText('https://prices.example.com/run');
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Agents', exact: true }).click();
  await expect(table(page)).toContainText('price-watch');
});

test('after an answer that the page is old, the dialog closes to the current state of the agent', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('external-agent-disable').click();
  await confirm(page).click();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Disabled');

  // Another admin changes the agent: the new world has the enabled agent at another version.
  harness.useWorld();
  await page.getByTestId('external-agent-enable').click();
  await confirm(page).click();
  await expect(page.getByRole('alertdialog')).toContainText('The agent changed after this page loaded.');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Enabled');
  await expect(page.getByTestId('external-agent-disable')).toBeVisible();
  await expect(message(page)).toContainText('This page now shows its current state.');
  await expect(message(page)).toBeFocused();

  // Another admin archives the agent.
  harness.useWorld({ externalArchived: true });
  await page.getByTestId('external-agent-disable').click();
  await confirm(page).click();
  await expect(page.getByRole('alertdialog')).toContainText('This agent is archived.');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('external-agent-state')).toHaveText('Archived');
  await expect(page.getByTestId('external-agent-archive')).toHaveCount(0);
  await expect(message(page)).toHaveText('This agent is archived. It cannot change.');
});

test('a later refusal of another kind does not cancel the refresh of an old page', async ({ page, harness }) => {
  const dialog = page.getByRole('alertdialog');
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('external-agent-disable').click();
  await confirm(page).click();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Disabled');

  // Another admin changes the agent. The first answer says that the page is old, the second one does not.
  harness.useWorld();
  await page.getByTestId('external-agent-enable').click();
  await confirm(page).click();
  await expect(dialog).toContainText('The agent changed after this page loaded.');
  harness.useWorld({ agents: { setExternalAgentEnabled: refuse } });
  await confirm(page).click();
  await expect(dialog).not.toContainText('The agent changed after this page loaded.');
  await expect(confirm(page)).toBeEnabled();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('external-agent-state')).toHaveText('Enabled');
  await expect(message(page)).toContainText('This page now shows its current state.');
  await expect(message(page)).toBeFocused();

  // The next dialog starts again: a refusal alone gives no message, and the focus goes back to the button.
  await page.getByTestId('external-agent-disable').click();
  await confirm(page).click();
  await expect(dialog.getByRole('alert')).not.toBeEmpty();
  await expect(confirm(page)).toBeEnabled();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('external-agent-disable')).toBeFocused();
  await expect(message(page)).toBeEmpty();
});

test('the dialog permits Cancel in the first state that shows a refusal', async ({ page, harness }) => {
  harness.useWorld({ agents: { setExternalAgentEnabled: refuse } });
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('external-agent-disable').click();
  const cancelDisabled = await disabledAtFirstText(page, DIALOG_CANCEL);
  await confirm(page).click();
  await expect(page.getByRole('alertdialog').getByRole('alert')).not.toBeEmpty();
  expect(await cancelDisabled()).toBe(false);
  await page.keyboard.press('Escape');
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
});

test('the dialog permits Cancel in the first state that shows a lost answer', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await page.route('**/*', (route) => (route.request().method() === 'POST' && route.request().headers()['next-action'] !== undefined ? route.abort() : route.fallback()));
  await page.getByTestId('external-agent-disable').click();
  const cancelDisabled = await disabledAtFirstText(page, DIALOG_CANCEL);
  await confirm(page).click();
  await expect(page.getByRole('alertdialog').getByRole('alert')).not.toBeEmpty();
  expect(await cancelDisabled()).toBe(false);
  await page.keyboard.press('Escape');
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
});

test('the form permits a submit in the first state that shows a refusal', async ({ page, harness }) => {
  harness.useWorld({ agents: { registerExternalAgent: refuse } });
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  const submitDisabled = await disabledAtFirstText(page, { alert: '#external-agent-message', button: 'button[type="submit"]', name: 'Register agent' });
  await submit(page).click();
  await expect(page.locator('#external-agent-message')).not.toBeEmpty();
  expect(await submitDisabled()).toBe(false);
});
