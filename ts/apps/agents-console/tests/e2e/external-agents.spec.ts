// SPDX-License-Identifier: Apache-2.0
//
// The external agents (SMA-1041): register, edit, disable, enable and archive, against the fake IAM and
// the fake host. The same for the credential of an agent (SMA-1045).
//
// These tests are the proof of the mounted wiring: the locks, the focus, the dialogs and the one refresh
// after a change. agent-setup.spec.ts explains `clickTwice`.
import { Code } from '@connectrpc/connect';
import { AgentCredentialResult, AgentFrameworkConfidence, AgentFrameworkSignal, AgentReachability, agentsError, createFakeExternalAgents } from '@paigasus/console-core/testing';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import type { Locator, Page } from '@playwright/test';
import { disabledAtFirstText } from './support/first-show';
import { expect, test, type Harness } from './support/harness';
import { ORG_ID } from './support/ids';
import { signIn } from './support/login';
import { AGENTS_PATH } from './support/ops-page';
import { isServerAction } from './support/server-action';
import { AGENTS_DESCRIPTOR, agentPrn, EXTERNAL_AGENT_ID, EXTERNAL_AGENT_LABEL, EXTERNAL_AGENT_URL, iamHandlers, NEW_EXTERNAL_AGENT_ID, ORG_NAME, ORG_PRN } from './support/world';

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

/** The host then reports no capability for a credential. */
function withoutCredentialCapability(harness: Harness): void {
  harness.agentsHttp.setServiceInfo({ ...AGENTS_DESCRIPTOR, capabilities: AGENTS_DESCRIPTOR.capabilities.filter((capability) => capability !== 'agents.external.credential') });
}

/** For a page with no refresh of its own: the test starts one. */
async function refreshPage(page: Page): Promise<void> {
  await page.evaluate(() => {
    (window as unknown as { next: { router: { refresh: () => void } } }).next.router.refresh();
  });
}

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
  await page.route('**/*', (route) => (isServerAction(route.request()) ? route.abort() : route.fallback()));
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

const AGAIN = /The credential field is empty\. Enter the credential again\./;
const credentialDialog = (page: Page): Locator => page.getByTestId('external-credential-confirm');
// Not getByLabel('Credential'): the card has that name too.
const credentialField = (page: Page): Locator => page.locator('#external-agent-credential');
const credentialState = (page: Page): Locator => page.getByTestId('external-agent-credential-state');
const setButton = (page: Page): Locator => page.getByTestId('external-credential-set');
const removeButton = (page: Page): Locator => page.getByTestId('external-credential-remove');
const inDialog = (page: Page, name: string): Locator => credentialDialog(page).getByRole('button', { name, exact: true });

test('an admin sets, replaces and removes the credential', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await expect(credentialState(page)).toHaveText('Not set');
  await setButton(page).click();
  await expect(credentialField(page)).toBeFocused();
  await expect(credentialField(page)).toHaveAccessibleName('Credential');
  await expect(credentialDialog(page)).toContainText('Set the credential?');
  await expect(credentialDialog(page)).toContainText(`Agent: ${EXTERNAL_AGENT_LABEL}`);
  await expect(credentialDialog(page)).toContainText(`URL: ${EXTERNAL_AGENT_URL}`);
  await credentialField(page).fill('first-credential-1 ');
  await clickTwice(inDialog(page, 'Set credential'));
  await expect(credentialDialog(page)).toHaveCount(0);
  await expect(toasts(page)).toContainText('The credential is set.');
  await expect(credentialState(page)).toHaveText('Set');
  await expect(setButton(page)).toHaveText('Replace credential');
  await expect(setButton(page)).toBeFocused();
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(1);
  expect(requests(harness, 'SetExternalAgentCredential')[0]).toMatchObject({ agentPrn: agentPrn(EXTERNAL_AGENT_ID), version: 1n, credential: { bearer: 'first-credential-1' } });

  // Enter in the field submits the dialog.
  await setButton(page).click();
  await expect(credentialField(page)).toBeFocused();
  await expect(credentialField(page)).toHaveAccessibleName('New credential');
  await expect(credentialDialog(page)).toContainText('Replace the credential?');
  await expect(credentialField(page)).toHaveValue('');
  await credentialField(page).fill('second-credential-2');
  await credentialField(page).press('Enter');
  await expect(credentialDialog(page)).toHaveCount(0);
  await expect(toasts(page)).toContainText('The credential is replaced.');
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(2);
  expect(requests(harness, 'SetExternalAgentCredential')[1]).toMatchObject({ version: 2n, credential: { bearer: 'second-credential-2' } });
  await expect(page.getByTestId('external-agent-registration').locator('dt', { hasText: 'Version' }).locator('+ dd')).toHaveText('3');

  await removeButton(page).click();
  await expect(inDialog(page, 'Cancel')).toBeFocused();
  await expect(credentialDialog(page)).toContainText('The gateway then calls this agent with no credential.');
  await expect(credentialField(page)).toHaveCount(0);
  await inDialog(page, 'Remove credential').click();
  await expect(toasts(page)).toContainText('The credential is removed.');
  await expect(credentialState(page)).toHaveText('Not set');
  await expect(removeButton(page)).toHaveCount(0);
  await expect(setButton(page)).toHaveText('Set credential');
  await expect(setButton(page)).toBeFocused();
  expect(requests(harness, 'ClearExternalAgentCredential')).toHaveLength(1);
  expect(requests(harness, 'ClearExternalAgentCredential')[0]).toMatchObject({ agentPrn: agentPrn(EXTERNAL_AGENT_ID), version: 3n });
});

test('a refused credential leaves an empty field', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await setButton(page).click();
  // The second refusal is equal to the first one. The focus goes to the field again.
  for (const value of ['Bearer abc', 'Bearer abc', '', 'Bearer abc']) {
    await credentialField(page).fill(value);
    await inDialog(page, 'Set credential').click();
    await expect(credentialField(page)).toBeFocused();
    await expect(credentialField(page)).toHaveValue('');
    await expect(credentialField(page)).toHaveAttribute('aria-invalid', 'true');
    // An empty submit took no value, so it shows only the error at the field.
    if (value === '') {
      await expect(credentialField(page)).toHaveAccessibleDescription(/Enter the credential\.$/);
      await expect(credentialField(page)).not.toHaveAccessibleDescription(/Do not add the word Bearer\./);
      await expect(credentialField(page)).not.toHaveAccessibleDescription(AGAIN);
    } else {
      await expect(credentialField(page)).toHaveAccessibleDescription(/Do not add the word Bearer\./);
      await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
    }
    await expect(credentialDialog(page).getByText(AGAIN)).toHaveCount(value === '' ? 0 : 1);
    await expect(credentialDialog(page).getByRole('alert')).not.toContainText(AGAIN);
    // The first character makes both texts false. The next refusal shows them again.
    await credentialField(page).press('x');
    await expect(credentialField(page)).toHaveValue('x');
    await expect(credentialField(page)).not.toHaveAttribute('aria-invalid', 'true');
    await expect(credentialField(page)).not.toHaveAccessibleDescription(/Do not add the word Bearer\.|Enter the credential/);
    await expect(credentialDialog(page).getByRole('alert')).toBeEmpty();
  }
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(0);
  await inDialog(page, 'Cancel').click();
  await expect(credentialDialog(page)).toHaveCount(0);
  await expect(setButton(page)).toBeFocused();
});

for (const [width, height] of [
  [667, 375],
  [375, 500],
] as const) {
  test(`a tall dialog scrolls on a short screen: ${width}x${height}`, async ({ page, harness }) => {
    // The http text makes the dialog taller.
    harness.useWorld({ externalUrl: 'http://travel.example.com/run' });
    await signIn(page, harness, AGENT_PATH);
    await page.setViewportSize({ width, height });
    await setButton(page).click();
    await credentialField(page).fill('Bearer abc');
    await credentialField(page).press('Enter');
    await expect(credentialField(page)).toHaveAttribute('aria-invalid', 'true');

    // The person sees the reason and the field before the first scroll.
    await expect(credentialDialog(page).locator('#external-agent-credential-error')).toBeInViewport({ ratio: 1 });
    await expect(credentialField(page)).toBeInViewport({ ratio: 1 });
    await expect(credentialField(page)).toBeFocused();

    // The complete dialog is on the screen.
    const box = await credentialDialog(page).boundingBox();
    expect(box?.y).toBeGreaterThanOrEqual(0);
    expect((box?.y ?? 0) + (box?.height ?? 0)).toBeLessThanOrEqual(height);

    // The wheel scrolls it, as a person does. `ratio: 1`: no part of the element is cut.
    const title = credentialDialog(page).getByRole('heading', { name: 'Set the credential?' });
    const button = inDialog(page, 'Set credential');
    await page.mouse.move(width / 2, height / 2);
    await page.mouse.wheel(0, 2000);
    await expect(button).toBeInViewport({ ratio: 1 });
    await page.mouse.wheel(0, -2000);
    await expect(title).toBeInViewport({ ratio: 1 });

    await credentialField(page).fill('first-credential-1');
    await button.scrollIntoViewIfNeeded();
    await expect(button).toBeInViewport({ ratio: 1 });
    await button.click();
    await expect(credentialDialog(page)).toHaveCount(0);
    expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(1);
  });
}

for (const [width, height] of [
  [667, 375],
  [375, 500],
] as const) {
  test(`a failure text is in view on a short screen: ${width}x${height}`, async ({ page, harness }) => {
    harness.useWorld({
      externalUrl: 'http://travel.example.com/run',
      agents: {
        setExternalAgentCredential: () => {
          throw agentsError(Code.Unavailable, 'agent-credential-sealing-failed');
        },
      },
    });
    await signIn(page, harness, AGENT_PATH);
    await page.setViewportSize({ width, height });
    await setButton(page).click();
    await credentialField(page).fill('first-credential-1');
    await credentialField(page).press('Enter');
    const alert = credentialDialog(page).getByRole('alert');
    await expect(alert).toContainText('The agent host could not encrypt the credential.');
    await expect(alert).toBeInViewport({ ratio: 1 });
    await expect(credentialField(page)).toBeInViewport({ ratio: 1 });
    await expect(credentialField(page)).toBeFocused();
  });
}

test('a dialog that fits does not scroll', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await page.setViewportSize({ width: 1280, height: 800 });
  await setButton(page).click();
  await expect(credentialDialog(page)).toBeVisible();
  expect(await credentialDialog(page).evaluate((dialog) => dialog.scrollHeight - dialog.clientHeight)).toBe(0);
});

test('the message of the card takes no space while it is empty', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  // The space between the last visible element of the card and its border is the padding of the card.
  const gap = await page.getByTestId('external-credential').evaluate((card) => {
    const last = card.querySelector('[data-testid="external-credential-set"]');
    const { paddingBottom, borderBottomWidth } = getComputedStyle(card);
    return card.getBoundingClientRect().bottom - (last?.getBoundingClientRect().bottom ?? 0) - Number.parseFloat(paddingBottom) - Number.parseFloat(borderBottomWidth);
  });
  expect(Math.abs(gap)).toBeLessThan(1);
  await expect(page.getByTestId('external-credential-message')).toHaveCount(1);
  await expect(page.getByTestId('external-credential-message')).toHaveRole('status');
});

test('Enter pressed two times while a set runs makes one request', async ({ page, harness }) => {
  const fake = createFakeExternalAgents({ orgId: ORG_ID, seeds: [{ id: EXTERNAL_AGENT_ID, label: EXTERNAL_AGENT_LABEL, url: EXTERNAL_AGENT_URL }] });
  let release = (): void => undefined;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  harness.useWorld({
    agents: {
      ...fake,
      setExternalAgentCredential: async (req) => {
        await released;
        return fake.setExternalAgentCredential(req);
      },
    },
  });
  let posts = 0;
  page.on('request', (request) => {
    if (isServerAction(request)) posts += 1;
  });
  await signIn(page, harness, AGENT_PATH);
  posts = 0;
  await setButton(page).click();
  await credentialField(page).fill('first-credential-1');
  await credentialField(page).press('Enter');
  await expect.poll(() => requests(harness, 'SetExternalAgentCredential')).toHaveLength(1);

  // The submit emptied the field, and an empty field makes no request. So the test puts a value into it.
  await credentialField(page).evaluate((field: HTMLInputElement) => {
    field.value = 'second-credential-2';
  });
  await credentialField(page).press('Enter');
  await credentialField(page).press('Enter');
  // No submit took the value.
  await expect(credentialField(page)).toHaveValue('second-credential-2');
  release();
  await expect(credentialDialog(page)).toHaveCount(0);
  await expect(toasts(page)).toContainText('The credential is set.');
  await expect(credentialState(page)).toHaveText('Set');
  expect(posts).toBe(1);
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(1);
  expect(requests(harness, 'SetExternalAgentCredential')[0]).toMatchObject({ credential: { bearer: 'first-credential-1' } });
});

for (const change of ['Set', 'Archive'] as const) {
  test(`after a lost answer, Cancel shows the current state of the agent: ${change}`, async ({ page, harness }) => {
    await signIn(page, harness, AGENT_PATH);
    // The host does the change, and the browser does not get the answer.
    await page.route('**/*', async (route) => {
      if (!isServerAction(route.request())) {
        await route.fallback();
        return;
      }
      await route.fetch();
      await route.abort();
    });
    let refreshes = 0;
    page.on('request', (request) => {
      if (request.method() === 'GET' && request.headers()['rsc'] !== undefined && new URL(request.url()).pathname === AGENT_PATH) refreshes += 1;
    });
    const dialog = page.getByRole('alertdialog');
    if (change === 'Set') {
      await setButton(page).click();
      await credentialField(page).fill('first-credential-1');
      await inDialog(page, 'Set credential').click();
    } else {
      await page.getByTestId('external-agent-archive').click();
      await confirm(page).click();
    }
    await expect(dialog.getByRole('alert')).toContainText('The change may be complete. Reload the page to see the state of the agent.');
    expect(refreshes).toBe(0);
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toHaveCount(0);
    if (change === 'Set') {
      await expect(credentialState(page)).toHaveText('Set');
      await expect(setButton(page)).toHaveText('Replace credential');
      await expect(setButton(page)).toBeFocused();
    } else {
      await expect(page.getByTestId('external-agent-state')).toHaveText('Archived');
      // The button is gone, so the focus is at the heading.
      await expect(page.getByTestId('external-agent-archive')).toHaveCount(0);
      await expect(page.getByTestId('external-agent-registration').getByRole('heading', { name: 'Registration' })).toBeFocused();
    }
    expect(refreshes).toBe(1);
  });
}

test('a closed dialog does not send the credential', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await setButton(page).click();
  await credentialField(page).fill('first-credential-1');
  // The form stays in the page for the close animation. A submit in that time must do nothing.
  const submitted = await credentialDialog(page).evaluate(async (dialog) => {
    const form = dialog.querySelector('form');
    const cancel = [...dialog.querySelectorAll('button')].find((button) => button.textContent === 'Cancel');
    cancel?.click();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    if (dialog.getAttribute('data-state') !== 'closed' || form?.isConnected !== true) return false;
    form.requestSubmit();
    return true;
  });
  expect(submitted).toBe(true);
  await expect(credentialDialog(page)).toHaveCount(0);
  await expect(setButton(page)).toBeFocused();
  await page.reload();
  await expect(credentialState(page)).toHaveText('Not set');
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(0);
});

test('an old page does not send the credential to a new URL', async ({ page, harness }) => {
  const newUrl = 'https://other.example.com/run';
  await signIn(page, harness, AGENT_PATH);
  await setButton(page).click();
  // Another admin changes the URL while the dialog is open.
  harness.useWorld({ externalUrl: newUrl, externalVersion: 2n });
  await credentialField(page).fill('first-credential-1');
  await inDialog(page, 'Set credential').click();
  await expect(credentialDialog(page).getByRole('alert')).toContainText('The agent changed after this page loaded.');
  // A second try in this dialog cannot work.
  await expect(credentialDialog(page)).not.toContainText('Enter the credential again.');
  expect(requests(harness, 'SetExternalAgentCredential')).toHaveLength(1);
  expect(requests(harness, 'SetExternalAgentCredential')[0]).toMatchObject({ version: 1n });
  await inDialog(page, 'Cancel').click();
  await expect(page.getByTestId('external-agent-url')).toHaveText(newUrl);
  await expect(credentialState(page)).toHaveText('Not set');
  await expect(page.getByTestId('external-credential-message')).toContainText('This page now shows its current state.');
  await expect(page.getByTestId('external-credential-message')).toBeFocused();
});

for (const change of ['Set', 'Remove'] as const) {
  test(`a late refresh does not change the target of an open dialog: ${change}`, async ({ page, harness }) => {
    const newUrl = 'https://other.example.com/run';
    const stored = change === 'Remove';
    const method = stored ? 'ClearExternalAgentCredential' : 'SetExternalAgentCredential';
    harness.useWorld({ externalCredentialSet: stored });
    await signIn(page, harness, AGENT_PATH);
    let release = (): void => undefined;
    const released = new Promise<void>((resolve) => {
      release = resolve;
    });
    let held = 0;
    // The refresh is a GET of this page with the header `rsc`. It waits here, before it gets to the server.
    await page.route(
      (url) => url.pathname === AGENT_PATH,
      async (route) => {
        if (route.request().method() === 'GET' && route.request().headers()['rsc'] !== undefined) {
          held += 1;
          await released;
        }
        await route.fallback();
      },
    );
    await setButton(page).click();
    await credentialField(page).fill('first-credential-1');
    await inDialog(page, stored ? 'Replace credential' : 'Set credential').click();
    await expect(credentialDialog(page)).toHaveCount(0);
    await expect.poll(() => held).toBe(1);

    // The next dialog opens before the refresh. Another admin changes the URL, then the refresh arrives.
    await (stored ? removeButton(page) : setButton(page)).click();
    if (!stored) await credentialField(page).fill('second-credential-2');
    harness.useWorld({ externalUrl: newUrl, externalVersion: 3n, externalCredentialSet: stored });
    release();
    await expect(page.getByTestId('external-agent-url')).toHaveText(newUrl);
    if (!stored) await expect.soft(credentialDialog(page)).toContainText(`URL: ${EXTERNAL_AGENT_URL}`);
    await inDialog(page, `${change} credential`).click();
    await expect.poll(() => requests(harness, method)).toHaveLength(1);
    expect(requests(harness, method)[0]).toMatchObject({ version: 1n });
    await expect(credentialDialog(page).getByRole('alert')).toContainText('The agent changed after this page loaded.');
    await inDialog(page, 'Cancel').click();
    await expect(page.getByTestId('external-credential-message')).toBeFocused();
    await page.reload();
    await expect(credentialState(page)).toHaveText(stored ? 'Set' : 'Not set');

    // The next dialog has the new target.
    if (!stored) {
      await setButton(page).click();
      await expect(credentialDialog(page)).toContainText(`URL: ${newUrl}`);
    }
  });
}

test('Remove works on a host with no public key', async ({ page, harness }) => {
  harness.useWorld({ externalCredentialSet: true, externalCredentialsConfigured: false });
  withoutCredentialCapability(harness);
  await signIn(page, harness, AGENT_PATH);
  await expect(page.getByTestId('external-credential')).toContainText('The operator did not set up credentials for external agents.');
  await expect(setButton(page)).toHaveCount(0);
  await removeButton(page).click();
  await inDialog(page, 'Remove credential').click();
  await expect(toasts(page)).toContainText('The credential is removed.');
  await expect(credentialState(page)).toHaveText('Not set');
  await expect(page.getByTestId('external-credential').getByRole('heading', { name: 'Credential' })).toBeFocused();
});

test('the http text shows for an http URL', async ({ page, harness }) => {
  const text = /This URL starts with http\. The credential goes over the network with no encryption\./;
  await signIn(page, harness, AGENT_PATH);
  await setButton(page).click();
  await expect(credentialField(page)).toHaveAccessibleDescription(/The console never shows it again\./);
  await expect(credentialField(page)).not.toHaveAccessibleDescription(text);
  harness.useWorld({ externalUrl: 'http://travel.example.com/run' });
  await page.goto(harness.url(AGENT_PATH));
  await setButton(page).click();
  await expect(credentialField(page)).toHaveAccessibleDescription(text);
});

const EDIT_PATH = `${AGENT_PATH}/edit`;
const OTHER_URL = 'https://other.example.com/run';
const formMessage = (page: Page): Locator => page.locator('#external-agent-message');
const save = (page: Page): Locator => page.getByRole('button', { name: 'Save changes' });
const choices = (page: Page): Locator => page.getByRole('radiogroup', { name: 'The stored credential' });
const newChoice = (page: Page): Locator => page.getByRole('radio', { name: 'Enter a new credential' });
const removeChoice = (page: Page): Locator => page.getByRole('radio', { name: 'Remove the credential' });

test('an admin registers an agent with a credential', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await expect(page.getByLabel('Credential (optional)')).toHaveAccessibleDescription(/The console never shows it again\./);
  await credentialField(page).fill(' first-credential-1');
  await clickTwice(submit(page));
  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  await expect(toasts(page)).toContainText('External agent registered.');
  await expect(credentialState(page)).toHaveText('Set');
  expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(1);
  expect(requests(harness, 'RegisterExternalAgent')[0]).toMatchObject({ credential: { bearer: 'first-credential-1' } });
});

test('a failed registration empties only the credential', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Label').fill('agent-01');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await credentialField(page).fill('first-credential-1');
  await submit(page).click();
  await expect(page.getByLabel('Label')).toBeFocused();
  await expect(page.getByLabel('Label')).toHaveValue('agent-01');
  await expect(page.getByLabel('URL')).toHaveValue('https://prices.example.com/run');
  await expect(credentialField(page)).toHaveValue('');
  await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
  await expect(credentialField(page)).not.toHaveAttribute('aria-invalid', 'true');
  await expect(formMessage(page)).not.toContainText(AGAIN);

  // The text stays while the field is empty, also after the user corrects the label.
  await page.getByLabel('Label').fill('agent-01b');
  await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
  await expect(formMessage(page)).toBeEmpty();
  await credentialField(page).press('x');
  await expect(credentialField(page)).toHaveValue('x');
  await expect(credentialField(page)).not.toHaveAccessibleDescription(AGAIN);
  await expect(formMessage(page)).toBeEmpty();
});

test('a refused credential shows at the field of the register form, and the first character hides it', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  // The second refusal is equal to the first one.
  for (const value of ['Bearer abc', 'Bearer abc']) {
    await credentialField(page).fill(value);
    await submit(page).click();
    await expect(credentialField(page)).toBeFocused();
    await expect(credentialField(page)).toHaveValue('');
    await expect(credentialField(page)).toHaveAccessibleDescription(/Do not add the word Bearer\./);
    await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
    await expect(page.getByText(AGAIN)).toHaveCount(1);
    await credentialField(page).press('x');
    await expect(credentialField(page)).toHaveValue('x');
    await expect(credentialField(page)).not.toHaveAttribute('aria-invalid', 'true');
    await expect(credentialField(page)).not.toHaveAccessibleDescription(AGAIN);
    await expect(formMessage(page)).toBeEmpty();
  }
  expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(0);
});

test('a new URL needs a decision', async ({ page, harness }) => {
  harness.useWorld({ externalCredentialSet: true });
  await signIn(page, harness, EDIT_PATH);
  await expect(page.getByRole('radio')).toHaveCount(0);
  await page.getByLabel('URL').fill(OTHER_URL);
  await expect(choices(page)).toHaveAccessibleDescription('The stored credential does not move to a new URL. Select what happens to it.');
  await expect(newChoice(page)).not.toBeChecked();
  await expect(removeChoice(page)).not.toBeChecked();
  await save(page).click();
  await expect(newChoice(page)).toBeFocused();
  await expect(choices(page)).toHaveAttribute('aria-invalid', 'true');
  await expect(choices(page)).toHaveAccessibleDescription(/Select what happens to the stored credential\./);
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(0);

  // With the keyboard: Space selects, and Tab goes through the second radio button to the field.
  await page.keyboard.press('Space');
  await expect(newChoice(page)).toBeChecked();
  await expect(choices(page)).not.toHaveAttribute('aria-invalid', 'true');
  await expect(formMessage(page)).toBeEmpty();
  await page.keyboard.press('Tab');
  await expect(removeChoice(page)).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(credentialField(page)).toBeFocused();
  await expect(credentialField(page)).toHaveAccessibleName('New credential');

  await save(page).click();
  await expect(credentialField(page)).toBeFocused();
  await expect(credentialField(page)).toHaveAttribute('aria-invalid', 'true');
  // The submit took no value.
  await expect(credentialField(page)).toHaveAccessibleDescription(/Enter the credential\.$/);
  await expect(credentialField(page)).not.toHaveAccessibleDescription(/Do not add the word Bearer\./);
  await expect(credentialField(page)).not.toHaveAccessibleDescription(AGAIN);
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(0);

  await credentialField(page).fill('second-credential-2');
  await credentialField(page).press('Enter');
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect(credentialState(page)).toHaveText('Set');
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(1);
  expect(requests(harness, 'UpdateExternalAgent')[0]).toMatchObject({ version: 1n, url: OTHER_URL, credentialChange: { case: 'newCredential', value: { bearer: 'second-credential-2' } } });
});

test('the edit form says what a new URL does, also with no stored credential', async ({ page, harness }) => {
  const text = /A new URL ends the open runs of this agent\. The change takes effect after at most 30 seconds\. If the gateway cannot load its routes, it can take 300 seconds\./;
  const url = page.getByLabel('URL');
  await signIn(page, harness, EDIT_PATH);
  await expect(url).not.toHaveAccessibleDescription(text);
  await url.fill(OTHER_URL);
  await expect(url).toHaveAccessibleDescription(text);
  await expect(page.getByRole('radio')).toHaveCount(0);
  await url.fill(` ${EXTERNAL_AGENT_URL} `);
  await expect(url).not.toHaveAccessibleDescription(text);

  // The register form has no old URL.
  await page.goto(harness.url(NEW_PATH));
  await url.fill(OTHER_URL);
  await expect(url).not.toHaveAccessibleDescription(text);
});

test('the choice of a removal says what it does', async ({ page, harness }) => {
  const text = 'The gateway then calls this agent with no credential. To revoke the credential, revoke it at the agent.';
  harness.useWorld({ externalCredentialSet: true });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('URL').fill(OTHER_URL);
  await expect(choices(page)).not.toContainText(text);
  await removeChoice(page).check();
  await expect(choices(page)).toContainText(text);
  await expect(removeChoice(page)).toHaveAccessibleDescription(text);
  await newChoice(page).check();
  await expect(choices(page)).not.toContainText(text);
});

test('the admin removes the credential with a new URL', async ({ page, harness }) => {
  harness.useWorld({ externalCredentialSet: true });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('URL').fill(OTHER_URL);
  await newChoice(page).check();
  await credentialField(page).fill('second-credential-2');
  await removeChoice(page).check();
  await expect(newChoice(page)).not.toBeChecked();
  await expect(credentialField(page)).toHaveCount(0);
  // The field does not keep the old value.
  await newChoice(page).check();
  await expect(credentialField(page)).toHaveValue('');
  await removeChoice(page).check();
  await save(page).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect(credentialState(page)).toHaveText('Not set');
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(1);
  expect(requests(harness, 'UpdateExternalAgent')[0]).toMatchObject({ url: OTHER_URL, credentialChange: { case: 'removeCredential', value: true } });
});

test('the old URL again removes the choice', async ({ page, harness }) => {
  harness.useWorld({ externalCredentialSet: true });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('URL').fill(OTHER_URL);
  await newChoice(page).check();
  await credentialField(page).fill('second-credential-2');
  await page.getByLabel('URL').fill(EXTERNAL_AGENT_URL);
  await expect(page.getByRole('radio')).toHaveCount(0);
  await expect(credentialField(page)).toHaveCount(0);
  await page.getByLabel('Description (optional)').fill('Plans a long trip.');
  await page.getByLabel('URL').fill(OTHER_URL);
  await expect(page.getByRole('radio')).toHaveCount(2);
  await expect(page.getByRole('radio', { checked: true })).toHaveCount(0);
  await page.getByLabel('URL').fill(EXTERNAL_AGENT_URL);
  await save(page).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  const [sent] = requests(harness, 'UpdateExternalAgent');
  expect(sent).toMatchObject({ description: 'Plans a long trip.' });
  expect(sent?.['url']).toBeUndefined();
  expect((sent?.['credentialChange'] as { case?: string } | undefined)?.case).toBeUndefined();
  await expect(credentialState(page)).toHaveText('Set');
});

for (const mode of ['register', 'edit'] as const) {
  test(`a host that ignores the credential: ${mode}`, async ({ page, harness }) => {
    const fake = createFakeExternalAgents({
      orgId: ORG_ID,
      newId: () => NEW_EXTERNAL_AGENT_ID,
      seeds: [{ id: EXTERNAL_AGENT_ID, label: EXTERNAL_AGENT_LABEL, url: EXTERNAL_AGENT_URL, credentialSet: true }],
    });
    harness.useWorld({
      agents: {
        ...fake,
        registerExternalAgent: (req) => fake.registerExternalAgent({ ...req, credential: undefined }),
        updateExternalAgent: (req) => fake.updateExternalAgent({ ...req, credentialChange: { case: 'removeCredential', value: true } }),
      },
    });
    const register = mode === 'register';
    await signIn(page, harness, register ? NEW_PATH : EDIT_PATH);
    if (register) await page.getByLabel('Label').fill('price-watch');
    await page.getByLabel('URL').fill(OTHER_URL);
    if (!register) await newChoice(page).check();
    await credentialField(page).fill('first-credential-1');
    await (register ? submit(page) : save(page)).click();
    await page.waitForURL(harness.url(register ? NEW_AGENT_PATH : AGENT_PATH));
    await expect(toasts(page)).toContainText(
      `External agent ${register ? 'registered' : 'saved'}, but the agent host did not store the credential. Set it on the page of the agent when the host supports credentials.`,
    );
    await expect(credentialState(page)).toHaveText('Not set');
  });
}

test('the form has no credential field on a host with no public key', async ({ page, harness }) => {
  harness.useWorld({ externalCredentialSet: true, externalCredentialsConfigured: false });
  withoutCredentialCapability(harness);
  const text = 'The operator did not set up credentials for external agents.';
  await signIn(page, harness, NEW_PATH);
  await expect(page.getByTestId('external-agent-form')).toContainText(text);
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await expect(credentialField(page)).toHaveCount(0);
  await submit(page).click();
  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  await expect(credentialState(page)).toHaveText('Not set');

  // The edit form offers only the removal.
  await page.goto(harness.url(EDIT_PATH));
  await page.getByLabel('URL').fill(OTHER_URL);
  await expect(choices(page)).toContainText(text);
  await expect(page.getByRole('radio')).toHaveCount(1);
  await save(page).click();
  await expect(removeChoice(page)).toBeFocused();
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(0);
  await removeChoice(page).check();
  await save(page).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect(credentialState(page)).toHaveText('Not set');
});

test('a late refresh does not change the target of an open edit form', async ({ page, harness }) => {
  const seed = { id: EXTERNAL_AGENT_ID, url: OTHER_URL, credentialSet: true, version: 2n };
  harness.useWorld({ externalCredentialSet: true });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('Description (optional)').fill('Plans a long trip.');
  // Another admin changes the agent, and the page refreshes. The new label in the title shows that the new
  // values are in the page. The console has no refresh of its own on this page, so the test starts one.
  harness.useWorld({ agents: createFakeExternalAgents({ orgId: ORG_ID, seeds: [{ ...seed, label: 'new-label' }] }) });
  await refreshPage(page);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('Edit new-label');
  await expect(page.getByLabel('Description (optional)')).toHaveValue('Plans a long trip.');
  await expect(page.getByLabel('URL')).toHaveValue(EXTERNAL_AGENT_URL);
  await expect(page.getByRole('radio')).toHaveCount(0);

  // This is the URL of the agent now, but the form shows the old one. So it is a new URL for this admin.
  await page.getByLabel('URL').fill(OTHER_URL);
  await newChoice(page).check();
  await credentialField(page).fill('second-credential-2');
  await save(page).click();
  await expect(formMessage(page)).toContainText('The agent changed after this page loaded.');
  await expect(formMessage(page)).toBeFocused();
  // A second try with this page cannot work.
  await expect(page.getByText(AGAIN)).toHaveCount(0);
  await expect(credentialField(page)).toHaveValue('');
  expect(requests(harness, 'UpdateExternalAgent')).toHaveLength(1);
  expect(requests(harness, 'UpdateExternalAgent')[0]).toMatchObject({ version: 1n, url: OTHER_URL });
});

test('the edit form permits a submit in the first state that shows a refusal', async ({ page, harness }) => {
  harness.useWorld({ agents: { updateExternalAgent: refuse } });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('Description (optional)').fill('Plans a long trip.');
  const saveDisabled = await disabledAtFirstText(page, { alert: '#external-agent-message', button: 'button[type="submit"]', name: 'Save changes' });
  await save(page).click();
  await expect(formMessage(page)).not.toBeEmpty();
  expect(await saveDisabled()).toBe(false);
});

const OWED = /The credential field is empty\. Enter the credential again, or select Register with no credential\./;
const withoutButton = (page: Page): Locator => page.getByTestId('external-register-without-credential');

for (const way of ['a new credential', 'no credential'] as const) {
  test(`a refused registration does not drop the credential: ${way}`, async ({ page, harness }) => {
    await signIn(page, harness, NEW_PATH);
    await page.getByLabel('Label').fill('agent-01');
    await page.getByLabel('URL').fill('https://prices.example.com/run');
    await credentialField(page).fill('first-credential-1');
    await submit(page).click();
    await expect(page.getByLabel('Label')).toBeFocused();
    await expect(withoutButton(page)).toHaveCount(0);
    expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(1);

    // Enter with an empty field makes no request, however often the admin presses it.
    await page.getByLabel('Label').fill('price-watch');
    for (const field of [page.getByLabel('Label'), credentialField(page)]) {
      await field.press('Enter');
      await expect(credentialField(page)).toBeFocused();
      await expect(credentialField(page)).toHaveAttribute('aria-invalid', 'true');
      await expect(credentialField(page)).toHaveAccessibleDescription(OWED);
      await expect(withoutButton(page)).toBeEnabled();
    }
    await submit(page).click();
    await expect(credentialField(page)).toBeFocused();

    // The first character hides the error and the button. An empty field is refused again.
    await credentialField(page).press('x');
    await expect(credentialField(page)).not.toHaveAttribute('aria-invalid', 'true');
    await expect(withoutButton(page)).toHaveCount(0);
    await credentialField(page).press('Backspace');
    await credentialField(page).press('Enter');
    await expect(withoutButton(page)).toBeVisible();
    expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(1);

    if (way === 'a new credential') {
      await credentialField(page).fill('second-credential-2');
      await credentialField(page).press('Enter');
    } else await clickTwice(withoutButton(page));
    await page.waitForURL(harness.url(NEW_AGENT_PATH));
    await expect(toasts(page)).toContainText('External agent registered.');
    await expect(credentialState(page)).toHaveText(way === 'a new credential' ? 'Set' : 'Not set');
    const sent = requests(harness, 'RegisterExternalAgent');
    expect(sent).toHaveLength(2);
    expect(sent[1]).toMatchObject({ label: 'price-watch' });
    if (way === 'a new credential') expect(sent[1]).toMatchObject({ credential: { bearer: 'second-credential-2' } });
    else expect(sent[1]?.['credential']).toBeUndefined();
  });
}

test('a lost answer of a registration does not drop the credential', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  let lose = true;
  await page.route('**/*', (route) => (lose && isServerAction(route.request()) ? route.abort() : route.fallback()));
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/run');
  await credentialField(page).fill('first-credential-1');
  await submit(page).click();
  await expect(formMessage(page)).toContainText('The agent may exist.');
  await expect(formMessage(page)).not.toContainText(AGAIN);
  await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
  await expect(formMessage(page)).toBeFocused();
  await expect(credentialField(page)).toHaveValue('');
  lose = false;
  await submit(page).click();
  await expect(credentialField(page)).toBeFocused();
  await expect(credentialField(page)).toHaveAccessibleDescription(OWED);
  await expect(formMessage(page)).toContainText('The agent may exist.');
  await expect(formMessage(page).getByRole('link', { name: 'Show the agents' })).toBeVisible();
  expect(requests(harness, 'RegisterExternalAgent')).toHaveLength(0);
});

test('the edit form asks for the credential again after a refusal that permits a second try', async ({ page, harness }) => {
  harness.useWorld({
    externalCredentialSet: true,
    agents: {
      updateExternalAgent: () => {
        throw agentsError(Code.Unavailable, 'agent-credential-sealing-failed');
      },
    },
  });
  await signIn(page, harness, EDIT_PATH);
  await page.getByLabel('URL').fill(OTHER_URL);
  await newChoice(page).check();
  await credentialField(page).fill('second-credential-2');
  await save(page).click();
  await expect(formMessage(page)).toContainText('The agent host could not encrypt the credential.');
  await expect(formMessage(page)).not.toContainText(AGAIN);
  await expect(credentialField(page)).toHaveAccessibleDescription(AGAIN);
  await expect(formMessage(page)).toBeFocused();
  await expect(credentialField(page)).toHaveValue('');
  await expect(newChoice(page)).toBeChecked();
  await expect(withoutButton(page)).toHaveCount(0);
  await credentialField(page).press('x');
  await expect(credentialField(page)).not.toHaveAccessibleDescription(AGAIN);
});

test('a late refresh does not remove the credential field of the register form', async ({ page, harness }) => {
  await signIn(page, harness, NEW_PATH);
  await credentialField(page).fill('first-credential-1');
  withoutCredentialCapability(harness);
  // The new name in the breadcrumb shows that the refreshed page is there.
  harness.iam.setHandlers({
    ...iamHandlers(),
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_PRN, slug: 'acme', name: 'New Name', status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE } }),
  });
  await refreshPage(page);
  await expect(page.getByText('New Name').first()).toBeVisible();
  await expect(credentialField(page)).toHaveValue('first-credential-1');
});

test('the list and the page show the status and the last check', async ({ page, harness }) => {
  harness.useWorld({
    externalCredentialSet: true,
    externalObservation: {
      reachability: AgentReachability.NOT_REACHABLE,
      reachabilityReason: 'http-401',
      lastCheckTime: 1_798_704_000n,
      credentialResult: AgentCredentialResult.REFUSED,
      credentialCheckTime: 1_798_704_000n,
    },
  });
  await signIn(page, harness, AGENTS_PATH);
  const row = table(page).getByRole('row').filter({ hasText: EXTERNAL_AGENT_LABEL });
  await expect(row).toContainText('Not authorized');
  await expect(row.locator('time')).toHaveAttribute('datetime', '2026-12-31T08:00:00Z');

  await row.getByRole('link', { name: EXTERNAL_AGENT_LABEL }).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  const status = page.getByTestId('external-agent-status');
  const result = page.getByTestId('external-agent-credential-result');
  await expect(page.getByTestId('external-agent-reason')).toHaveText('The health path answered with the HTTP status 401.');
  await expect(result).toContainText('The agent refused the credential of the gateway at the last call');
  await expect(status).toHaveText('Not authorized');

  // A new credential: the last call says nothing about it. The probe result stays.
  await setButton(page).click();
  await credentialField(page).fill('new-credential-1');
  await inDialog(page, 'Replace credential').click();
  await expect(toasts(page)).toContainText('The credential is replaced.');
  await expect(result).toHaveText('Not known');
  await expect(status).toHaveText('Not reachable');
});

// SMA-1054. The framework of an external agent.
const HOSTILE = '<img src=x onerror="window.__hostile=1"><script>window.__hostile=1</script>';
const detection = (value: string) => ({
  framework: 'strands',
  version: '1.2.3',
  confidence: AgentFrameworkConfidence.HIGH,
  firstTime: 1_798_704_000n,
  lastTime: 1_798_704_000n,
  evidence: [{ signal: AgentFrameworkSignal.PROBE, ruleId: 'strands.ping-body', value, observeTime: 1_798_704_000n }],
});
const shown = (page: Page): Locator => page.getByTestId('external-framework-shown');
const frameworkDialog = (page: Page): Locator => page.getByTestId('external-framework-confirm');

test('an admin sets the framework by hand, and clears it', async ({ page, harness }) => {
  harness.useWorld({ externalFramework: { detection: detection('Strands/1.2') } });
  await signIn(page, harness, AGENTS_PATH);
  const row = table(page).getByRole('row').filter({ hasText: EXTERNAL_AGENT_LABEL });
  await expect(row).toContainText('Strands');
  await expect(row).toContainText('detected, high confidence');

  await page.goto(harness.url(AGENT_PATH));
  await expect(shown(page)).toContainText('detected, high confidence');
  await expect(page.getByTestId('external-framework-note')).toHaveText('The detected value is a hint from signals of the agent. It is not verified.');
  await expect(page.getByTestId('external-framework-clear')).toHaveCount(0);

  // With no selection, the console makes no call.
  await page.getByTestId('external-framework-set').click();
  await frameworkDialog(page).getByRole('button', { name: 'Set framework' }).click();
  await expect(frameworkDialog(page)).toContainText('Select a framework or enter a name.');
  await expect(frameworkDialog(page).getByLabel('Framework')).toBeFocused();
  expect(requests(harness, 'SetDeclaredFramework')).toHaveLength(0);

  await frameworkDialog(page).getByLabel('Framework').selectOption('langgraph');
  // The text about the old value goes away with the new selection.
  await expect(frameworkDialog(page)).not.toContainText('Select a framework or enter a name.');
  await frameworkDialog(page).getByRole('button', { name: 'Set framework' }).click();
  await expect(toasts(page)).toContainText('The framework is set.');
  await expect(frameworkDialog(page)).toHaveCount(0);
  await expect(shown(page)).toContainText('LangGraph');
  await expect(shown(page)).toContainText('set by an admin');
  // The page still shows the detected value.
  await expect(page.getByTestId('external-framework-detected')).toContainText('Strands');
  await expect(page.getByTestId('external-framework-set')).toHaveText('Change framework');
  await expect(page.getByTestId('external-framework-set')).toBeFocused();
  expect(requests(harness, 'SetDeclaredFramework')[0]).toMatchObject({ version: 1n, framework: 'langgraph' });

  await page.goto(harness.url(AGENTS_PATH));
  await expect(row).toContainText('LangGraph');
  await expect(row).toContainText('set by an admin');

  await page.goto(harness.url(AGENT_PATH));
  await page.getByTestId('external-framework-clear').click();
  await frameworkDialog(page).getByRole('button', { name: 'Clear declared value' }).click();
  await expect(toasts(page)).toContainText('The declared value is cleared.');
  await expect(shown(page)).toContainText('Strands');
  await expect(shown(page)).toContainText('detected, high confidence');
  await expect(page.getByTestId('external-framework-clear')).toHaveCount(0);
  await expect(page.getByTestId('external-framework-set')).toBeFocused();
  expect(requests(harness, 'SetDeclaredFramework')[1]).toMatchObject({ version: 2n, framework: '' });

  await page.goto(harness.url(AGENTS_PATH));
  await expect(row).toContainText('detected, high confidence');
});

test('a custom framework name, after a change of another admin', async ({ page, harness }) => {
  harness.useWorld({ externalFramework: { detection: detection('Strands/1.2') } });
  await signIn(page, harness, AGENT_PATH);
  await page.getByTestId('external-framework-set').click();
  await frameworkDialog(page).getByLabel('Framework').selectOption({ label: 'Custom name' });
  await frameworkDialog(page).getByLabel('Custom name').fill('in-house kit');

  // Another admin changes the record while the dialog is open.
  harness.useWorld({ externalFramework: { detection: detection('Strands/1.2') }, externalVersion: 2n });
  await frameworkDialog(page).getByRole('button', { name: 'Set framework' }).click();
  await expect(frameworkDialog(page)).toContainText('The agent changed after this page loaded.');
  await frameworkDialog(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('external-framework-message')).toContainText('This page now shows its current state.');
  await expect(shown(page)).toContainText('Strands');

  // The refresh read the new version, so a second try works. Enter in the field confirms.
  await page.getByTestId('external-framework-set').click();
  await frameworkDialog(page).getByLabel('Framework').selectOption({ label: 'Custom name' });
  await frameworkDialog(page).getByLabel('Custom name').fill('in-house kit');
  await frameworkDialog(page).getByLabel('Custom name').press('Enter');
  await expect(toasts(page)).toContainText('The framework is set.');
  await expect(shown(page)).toContainText('in-house kit');
});

test('evidence with HTML and a script shows as text', async ({ page, harness }) => {
  harness.useWorld({ externalFramework: { detection: detection(HOSTILE) } });
  await signIn(page, harness, AGENT_PATH);
  const evidence = page.getByTestId('external-framework-evidence');
  await expect(evidence).toContainText(HOSTILE);
  await expect(evidence.locator('img, script, a')).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { __hostile?: number }).__hostile)).toBeUndefined();
});

test('an older agent host shows unknown, with no framework card and no control', async ({ page, harness }) => {
  harness.useWorld({ externalFrameworks: false, externalFramework: { detection: detection('Strands/1.2') } });
  await signIn(page, harness, AGENT_PATH);
  await expect(page.getByTestId('external-agent-observed')).toContainText('unknown');
  await expect(page.getByTestId('external-agent-framework')).toHaveCount(0);
  await expect(page.getByTestId('external-framework-set')).toHaveCount(0);
  expect(requests(harness, 'SetDeclaredFramework')).toHaveLength(0);
});
