// SPDX-License-Identifier: Apache-2.0
//
// The setup of an agent (SMA-1001): Create agent and Bind inbox, against the fake IAM and the fake host.
// No unit test proves this, so these tests are the only proof of the mounted wiring: the locks, the focus,
// the steps of the dialog and the one refresh after a bind.
//
// TWO CLICKS. A real double click is two events, and React renders between them, so a disabled button
// alone stops the second click. `clickTwice` clicks two times in one task, before the next render. Only
// the lock of the component stops that second click.
import { Code } from '@connectrpc/connect';
import type { Locator, Page, Request } from '@playwright/test';
import { agentsError } from '@paigasus/console-core/testing';
import { expect, test, type Harness } from './support/harness';
import { signIn, waitForHydration } from './support/login';
import { AGENTS_PATH, open, ORG_PATH } from './support/ops-page';
import { AGENT_OPTIONS, agentId, agentPrn, BUILD_BOT_PRN, iamHandlers, NEW_AGENT_ID, newInboxId, ORG_PRN, PRINCIPAL_PRN } from './support/world';

const NEW_PATH = `${ORG_PATH}/agents/new`;
const NEW_AGENT_PATH = `${ORG_PATH}/agents/${NEW_AGENT_ID}`;
/** An agent with no inbox at the start. */
const AGENT_PATH = `${ORG_PATH}/agents/${agentId(1)}`;

const hostRequests = <T>(harness: Harness, method: 'CreateAgent' | 'CreateInbox'): T[] => harness.agents.registryCalls.filter((call) => call.method === method).map((call) => call.request as T);
const creates = (harness: Harness): { orgPrn: string; name: string; model: string; instructions: string; tools: string[]; egressDomains?: { domains: string[] } }[] =>
  hostRequests(harness, 'CreateAgent');
const binds = (harness: Harness): { agentPrn: string; principalPrn: string }[] => hostRequests(harness, 'CreateInbox');
/** The fake IAM keeps its calls for the whole worker, so a test compares with the count at its start. */
const accountLists = (harness: Harness): number => harness.iam.callsTo('serviceAccounts.listServiceAccounts').length;

const isAction = (request: Request): boolean => request.method() === 'POST' && request.headers()['next-action'] !== undefined;

async function clickTwice(button: Locator): Promise<void> {
  await expect(button).toBeEnabled();
  await button.evaluate((element: HTMLElement) => {
    element.click();
    element.click();
  });
}

/** A call that the host holds until `release()`. */
function gate(): { readonly arrived: Promise<void>; readonly wait: () => Promise<void>; release(): void } {
  let arrive: () => void = () => undefined;
  let release: () => void = () => undefined;
  const arrived = new Promise<void>((resolve) => {
    arrive = resolve;
  });
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  return {
    arrived,
    wait: () => {
      arrive();
      return released;
    },
    release: () => {
      release();
    },
  };
}

const createButton = (page: Page): Locator => page.getByRole('button', { name: 'Create agent' });
const bindButton = (page: Page): Locator => page.getByTestId('bind-inbox');
const confirmButton = (page: Page): Locator => page.getByTestId('bind-inbox-confirm').getByRole('button', { name: 'Bind inbox' });
const backButton = (page: Page): Locator => page.getByTestId('bind-inbox-confirm').getByRole('button', { name: 'Back' });
const message = (page: Page): Locator => page.getByTestId('bind-inbox-message');
const inboxRows = (page: Page): Locator => page.getByTestId('agent-inboxes').locator('tbody tr');

/** Opens the dialog and waits for the list of service accounts. */
async function openDialog(page: Page): Promise<void> {
  await bindButton(page).click();
  await expect(page.getByRole('combobox', { name: 'Service account' })).toBeVisible();
}

async function toSecondStep(page: Page): Promise<void> {
  await page.getByRole('button', { name: 'Continue' }).click();
  await expect(page.getByTestId('bind-inbox-confirm')).toBeVisible();
}

/**
 * The dialog is open on the second step and names `principal`. A closing dialog stays visible for its
 * animation, so this reads `data-state`.
 */
async function expectSecondStep(page: Page, principal: string): Promise<void> {
  await expect(page.locator('[role="dialog"][data-state="open"]')).toHaveCount(1);
  await expect(page.getByRole('dialog')).toContainText(`Bind an inbox for ${principal}?`);
  await expect(confirmButton(page)).toBeEnabled();
}

test('a user creates an agent from the Agents page, then binds an inbox to "Me" and to a service account', async ({ page, harness }) => {
  await signIn(page, harness, AGENTS_PATH);
  await page.getByRole('link', { name: 'Create agent' }).click();
  await page.waitForURL(harness.url(NEW_PATH));

  await page.getByLabel('Name').fill('Triage agent');
  await page.getByLabel('Model').selectOption('claude-opus-5-5');
  // The keyboard makes the line breaks, as a user does.
  const instructions = page.getByLabel('Instructions');
  await instructions.pressSequentially('Read the ticket.');
  await instructions.press('Enter');
  await instructions.press('Enter');
  await instructions.pressSequentially('Answer in short sentences.');
  await page.getByRole('checkbox', { name: 'send_message' }).check();
  await page.getByLabel('Egress domains (optional), one per line').fill('api.example.com\n\ndocs.example.com');
  await createButton(page).click();

  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  // The form is gone, so the message is a toast. It stays through the navigation.
  await expect(page.getByTestId('toast-region')).toContainText('Agent created.');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('Triage agent');
  expect(creates(harness)).toHaveLength(1);
  expect(creates(harness)[0]).toMatchObject({
    orgPrn: ORG_PRN,
    name: 'Triage agent',
    model: 'claude-opus-5-5',
    // LF only: a form field changes LF to CRLF, and the action takes a plain argument.
    instructions: 'Read the ticket.\n\nAnswer in short sentences.',
    tools: ['send_message'],
    egressDomains: { domains: ['api.example.com', 'docs.example.com'] },
  });

  await expect(page.getByText('This agent has no inboxes.')).toBeVisible();
  await openDialog(page);
  await toSecondStep(page);
  await confirmButton(page).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(message(page)).toContainText('The inbox is bound.');
  await expect(message(page).getByRole('link', { name: 'Open the inbox' })).toHaveAttribute('href', `${ORG_PATH}/inboxes/${newInboxId(0)}`);
  await expect(inboxRows(page)).toHaveCount(1);

  await openDialog(page);
  await page.getByRole('radio', { name: 'A service account of this organization' }).check();
  // The disabled account is not offered.
  await expect(page.getByRole('combobox', { name: 'Service account' }).locator('option')).toHaveText(['build-bot']);
  await toSecondStep(page);
  await expect(page.getByRole('dialog')).toContainText('Bind an inbox for build-bot?');
  await confirmButton(page).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(inboxRows(page)).toHaveCount(2);

  const prn = agentPrn(NEW_AGENT_ID);
  expect(binds(harness).map((bind) => ({ agentPrn: bind.agentPrn, principalPrn: bind.principalPrn }))).toEqual([
    { agentPrn: prn, principalPrn: PRINCIPAL_PRN },
    { agentPrn: prn, principalPrn: BUILD_BOT_PRN },
  ]);
});

test('two clicks on Create agent before the next render send one CreateAgent', async ({ page, harness }) => {
  const held = gate();
  harness.useWorld({
    agents: {
      createAgent: async () => {
        await held.wait();
        throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      },
    },
  });
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Name').fill('Twice');
  await page.getByLabel('Instructions').fill('Answer.');
  await clickTwice(createButton(page));
  await held.arrived;
  held.release();

  await expect(page.locator('#create-agent-message')).toContainText('An active agent of this organization, hosted or external, has this name.');
  // The button is enabled again only when no action of the form runs any more, so no second call can follow.
  await expect(createButton(page)).toBeEnabled();
  expect(creates(harness)).toHaveLength(1);
});

test('after an error the focus goes to the wrong field or to the message, and the typed values stay', async ({ page, harness }) => {
  harness.useWorld({
    agents: {
      createAgent: () => {
        throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      },
    },
  });
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Instructions').fill('First line.\nSecond line.');
  await page.getByRole('checkbox', { name: 'memory' }).check();
  await page.getByLabel('Model').selectOption('claude-opus-5-5');

  // An empty name: the console refuses it, and no call reaches the host.
  await createButton(page).click();
  await expect(page.getByLabel('Name')).toBeFocused();
  await expect(page.getByLabel('Name')).toHaveAttribute('aria-invalid', 'true');
  expect(creates(harness)).toHaveLength(0);

  await page.getByLabel('Name').fill('Taken');
  await createButton(page).click();
  await expect(page.locator('#create-agent-message')).toContainText('An active agent of this organization, hosted or external, has this name.');
  await expect(page.getByLabel('Name')).toBeFocused();
  await expect(page.getByLabel('Name')).toHaveAttribute('aria-invalid', 'true');
  await expect(page.getByLabel('Name')).toHaveAccessibleDescription('An active agent of this organization, hosted or external, has this name.');
  await expect(page.getByLabel('Name')).toHaveValue('Taken');
  await expect(page.getByLabel('Model')).toHaveValue('claude-opus-5-5');
  await expect(page.getByLabel('Instructions')).toHaveValue('First line.\nSecond line.');
  // A refusal gives no toast.
  await expect(page.getByTestId('toast-region')).not.toContainText('Agent created.');
  await expect(page.getByRole('checkbox', { name: 'memory' })).toBeChecked();
  expect(new URL(page.url()).pathname).toBe(NEW_PATH);
  expect(creates(harness).map((create) => create.instructions)).toEqual(['First line.\nSecond line.']);

  // A new name is not the taken one, so the error goes away.
  await page.getByLabel('Name').fill('Taken2');
  await expect(page.getByLabel('Name')).not.toHaveAttribute('aria-invalid', 'true');
  await expect(page.locator('#create-agent-message')).not.toContainText('has this name');
});

// The focus moves while the transition of the create can still be pending. A disabled control takes no
// focus, so only the mounted form shows this.
for (const [what, refusal] of [
  ['a model that supports only the Responses API', () => agentsError(Code.FailedPrecondition, 'model-api-unsupported')],
  ['an invalid model', () => agentsError(Code.InvalidArgument, 'invalid-agent-field', 'refused', { field: 'model' })],
] as const) {
  test(`after ${what} the focus goes to the Model field`, async ({ page, harness }) => {
    harness.useWorld({
      agents: {
        createAgent: () => {
          throw refusal();
        },
      },
    });
    await signIn(page, harness, NEW_PATH);
    await page.getByLabel('Name').fill('Refused');
    await page.getByLabel('Instructions').fill('Answer.');
    await createButton(page).click();
    const model = page.getByLabel('Model');
    await expect(model).toHaveAttribute('aria-invalid', 'true');
    // The button is enabled again only when the action has ended.
    await expect(createButton(page)).toBeEnabled();
    await expect(model).toBeFocused();
  });
}

test('the model cannot change while a create runs, so a late refusal is about the shown model', async ({ page, harness }) => {
  const held = gate();
  harness.useWorld({
    agents: {
      createAgent: async () => {
        await held.wait();
        throw agentsError(Code.FailedPrecondition, 'model-api-unsupported');
      },
    },
  });
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Name').fill('Refused');
  await page.getByLabel('Instructions').fill('Answer.');
  const model = page.getByLabel('Model');
  const sent = await model.inputValue();
  const other = await model.locator('option').nth(1).getAttribute('value');
  if (other === null || other === sent) throw new Error('the test needs a second model');
  await createButton(page).click();
  await held.arrived;
  await expect(model).toHaveAttribute('aria-disabled', 'true');
  // Playwright waits while a control has aria-disabled, also with `force`. A person can still change
  // the select, so the test changes it in the page.
  await model.evaluate((select: HTMLSelectElement, value) => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  }, other);
  await expect(model).toHaveValue(sent);
  held.release();
  await expect(model).toHaveAttribute('aria-invalid', 'true');
  await expect(model).toHaveValue(sent);
});

test('the timer tools are a set: a broken set gives an error at Tools, and a complete set creates the agent', async ({ page, harness }) => {
  harness.useWorld({ agents: { getAgentOptions: () => ({ ...AGENT_OPTIONS, tools: ['memory', 'schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer'] }) } });
  await signIn(page, harness, NEW_PATH);
  await page.getByLabel('Name').fill('Timed');
  await page.getByLabel('Instructions').fill('Answer.');
  const maker = page.getByRole('checkbox', { name: 'schedule_follow_up' });
  await expect(maker).toHaveAccessibleDescription('To use schedule_follow_up or create_schedule, also select list_timers and cancel_timer.');
  await maker.check();
  await createButton(page).click();
  await expect(maker).toHaveAttribute('aria-invalid', 'true');
  await expect(maker).toHaveAccessibleDescription(/or clear schedule_follow_up and create_schedule\.$/);
  await expect(page.getByRole('checkbox', { name: 'memory' })).toBeFocused();
  expect(creates(harness)).toHaveLength(0);

  await page.getByRole('checkbox', { name: 'list_timers' }).check();
  await page.getByRole('checkbox', { name: 'cancel_timer' }).check();
  await createButton(page).click();
  await page.waitForURL(harness.url(NEW_AGENT_PATH));
  expect(creates(harness).map((create) => create.tools)).toEqual([['schedule_follow_up', 'list_timers', 'cancel_timer']]);
});

test('the dialog reads the list each time it opens, and Continue and a double click on it bind nothing', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  const before = accountLists(harness);
  await expect(bindButton(page)).toBeEnabled();
  expect(accountLists(harness), 'a view of the page reads no list').toBe(before);

  await openDialog(page);
  expect(accountLists(harness)).toBe(before + 1);

  const actions: Request[] = [];
  page.on('request', (request) => {
    if (isAction(request)) actions.push(request);
  });
  // Enter in the first step is Continue.
  await page.getByRole('radio', { name: 'Me' }).press('Enter');
  await expect(page.getByTestId('bind-inbox-confirm')).toBeVisible();
  await expect(backButton(page)).toBeFocused();
  // Back keeps the choice and the typed PRN, and the focus goes to the chosen radio button.
  await backButton(page).click();
  await expect(page.getByRole('radio', { name: 'Me' })).toBeFocused();
  // Continue with an empty PRN puts the focus on the PRN field.
  await page.getByRole('radio', { name: 'Another service account (PRN)' }).check();
  await page.getByRole('button', { name: 'Continue' }).click();
  await expect(page.getByRole('textbox', { name: 'PRN of the service account' })).toBeFocused();
  await expect(page.getByTestId('bind-inbox-choose')).toBeVisible();
  await page.getByRole('textbox', { name: 'PRN of the service account' }).fill(BUILD_BOT_PRN);
  await toSecondStep(page);
  await backButton(page).click();
  await expect(page.getByRole('radio', { name: 'Another service account (PRN)' })).toBeChecked();
  await expect(page.getByRole('radio', { name: 'Another service account (PRN)' })).toBeFocused();
  await expect(page.getByRole('textbox', { name: 'PRN of the service account' })).toHaveValue(BUILD_BOT_PRN);

  expect(actions).toHaveLength(0);
  expect(binds(harness)).toHaveLength(0);

  // A real double click on Continue. The second step is smaller than the first, so the second click lands
  // outside the dialog. The dialog must stay open on the second step.
  await page.getByRole('radio', { name: 'A service account of this organization' }).check();
  await page.getByRole('button', { name: 'Continue' }).dblclick();
  await expectSecondStep(page, 'build-bot');
  expect(actions).toHaveLength(0);

  // On the first step, a click outside closes the dialog, as before.
  await backButton(page).click();
  await expect(page.getByTestId('bind-inbox-choose')).toBeVisible();
  await page.mouse.click(4, 4);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  // The list of the new opening comes after each earlier action, so a bind would be here now.
  await openDialog(page);
  expect(accountLists(harness)).toBe(before + 2);
  expect(binds(harness)).toHaveLength(0);
});

test.describe('with touch input', () => {
  test.use({ hasTouch: true });

  test('a tap outside closes the first step and not the second step', async ({ page, harness }) => {
    await signIn(page, harness, AGENT_PATH);
    await openDialog(page);
    await page.touchscreen.tap(4, 4);
    await expect(page.getByRole('dialog')).toHaveCount(0);

    await openDialog(page);
    await toSecondStep(page);
    await page.touchscreen.tap(4, 4);
    await expectSecondStep(page, 'Ada Lovelace');
    await backButton(page).click();
    await expect(page.getByTestId('bind-inbox-choose')).toBeVisible();
    expect(binds(harness)).toHaveLength(0);
  });
});

test('a click with detail 2 on Bind inbox, the second click of a double click, does not bind', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await openDialog(page);
  await toSecondStep(page);
  // The browser gives the second click of a double click `detail: 2`, on whatever button is there then.
  await confirmButton(page).dispatchEvent('click', { detail: 2 });
  await expect(confirmButton(page)).toBeEnabled();
  await backButton(page).click();
  await expect(page.getByTestId('bind-inbox-choose')).toBeVisible();
  expect(binds(harness)).toHaveLength(0);
});

test('Cancel, Escape and the close button give the focus back to the Bind inbox button', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  const closes: (() => Promise<void>)[] = [() => page.getByRole('button', { name: 'Cancel' }).click(), () => page.keyboard.press('Escape'), () => page.getByRole('button', { name: 'Close' }).click()];
  for (const close of closes) {
    await openDialog(page);
    await close();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(bindButton(page)).toBeFocused();
  }
  expect(binds(harness)).toHaveLength(0);
});

test('two clicks on Bind inbox send one CreateInbox, and Escape, the close button and a click outside do nothing while it runs', async ({ page, harness }) => {
  const held = gate();
  harness.useWorld({
    agents: {
      createInbox: async () => {
        await held.wait();
        throw agentsError(Code.AlreadyExists, 'inbox-exists');
      },
    },
  });
  await signIn(page, harness, AGENT_PATH);
  await openDialog(page);
  await toSecondStep(page);
  await clickTwice(confirmButton(page));
  await held.arrived;

  await expect(confirmButton(page)).toBeDisabled();
  await expect(backButton(page)).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Close' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await page.mouse.click(4, 4);
  await expect(page.locator('[role="dialog"][data-state="open"]')).toHaveCount(1);
  held.release();

  await expect(page.getByRole('dialog').getByRole('alert')).toContainText('This principal already has an inbox at this agent.');
  // Back is enabled again only when no action of the dialog runs any more, so no second call can follow.
  await expect(backButton(page)).toBeEnabled();
  expect(binds(harness)).toHaveLength(1);
});

test('a failed bind keeps the dialog open with its text and the choice, and the focus on Back', async ({ page, harness }) => {
  harness.useWorld({
    agents: {
      createInbox: () => {
        throw agentsError(Code.AlreadyExists, 'inbox-exists');
      },
    },
  });
  await signIn(page, harness, AGENT_PATH);
  await openDialog(page);
  await page.getByRole('radio', { name: 'A service account of this organization' }).check();
  await toSecondStep(page);
  await confirmButton(page).click();

  const alert = page.getByRole('dialog').getByRole('alert');
  await expect(alert).toContainText('This principal already has an inbox at this agent.');
  await expect(page.getByRole('dialog')).toContainText('Bind an inbox for build-bot?');
  await expect(backButton(page)).toBeFocused();
  await expect(message(page)).toBeEmpty();
  await backButton(page).click();
  await expect(page.getByRole('radio', { name: 'A service account of this organization' })).toBeChecked();
});

test('after a bind the focus is on the message, one refresh runs, and the message stays with the new inbox', async ({ page, harness }) => {
  await signIn(page, harness, AGENT_PATH);
  await waitForHydration(page);
  await expect(page.getByText('This agent has no inboxes.')).toBeVisible();
  // A router.refresh() is an RSC request of this page that is not a prefetch.
  const refreshes: Request[] = [];
  page.on('request', (request) => {
    const headers = request.headers();
    if (request.method() === 'GET' && headers['rsc'] === '1' && headers['next-router-prefetch'] === undefined && new URL(request.url()).pathname === AGENT_PATH) refreshes.push(request);
  });
  await openDialog(page);
  await toSecondStep(page);
  await confirmButton(page).click();

  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(inboxRows(page)).toHaveCount(1);
  await expect(message(page)).toContainText('The inbox is bound.');
  await expect(message(page)).toBeFocused();
  await expect(bindButton(page)).not.toBeFocused();

  // The router runs a refresh and a Server Action one after the other. So when the list of a new opening is
  // here, each refresh of the bind has its request.
  await openDialog(page);
  expect(refreshes).toHaveLength(1);
});

test('a user with no ManageAgents gets no Create agent link and no Bind inbox button', async ({ page, harness }) => {
  await signIn(page, harness, AGENTS_PATH);
  // The positive control: with the default answer, both controls are here.
  await expect(page.getByRole('link', { name: 'Create agent' })).toBeVisible();
  await open(page, harness, AGENT_PATH);
  await expect(bindButton(page)).toBeVisible();

  harness.iam.setHandlers({ ...iamHandlers(), 'authz.isAuthorized': (req) => ({ allowed: req.action !== 'ManageAgents', determiningPolicies: [], reason: '' }) });
  await open(page, harness, AGENTS_PATH);
  await expect(page.getByTestId('agent-table')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Create agent' })).toHaveCount(0);
  await open(page, harness, AGENT_PATH);
  await expect(page.getByTestId('agent-inboxes')).toBeVisible();
  await expect(bindButton(page)).toHaveCount(0);
});
