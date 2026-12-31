// SPDX-License-Identifier: Apache-2.0
//
// The Models tab with the REAL gateway (SMA-1019 spec § 7). The file name starts with `playground`,
// so the playground project runs it. The console saves a key in the fake IAM; the real gateway reads
// the sealed key from the same world, opens it and asks the mock vendor. So a test result also proves
// that the gateway opened the blob, and with that the AAD of model-routes.ts. The mock is not the
// vendor, so a good key gives `answered`. The fake IAM is not Cedar: these rows prove the wiring.
import type { Locator, Page } from '@playwright/test';
import { describeUnread } from '@paigasus/console-core/testing';
import { scanned, startResponseScan } from '@paigasus/console-core/testing/playwright';
import { signIn, waitForHydration } from './support/login';
import { E2E_SECOND_KEY, E2E_TYPED_KEY, E2E_WRONG_KEY } from './support/mock-openai';
import { E2E_CREDENTIAL_NAME } from './support/model-routes';
import { expect, test, type PlaygroundHarness } from './support/playground-harness';
import { ORG_ID, PROJECT_ID, TEAM_ID, TEAM_NAME } from './support/world';

const ORG_MODELS = `/gateway/orgs/${ORG_ID}/models`;
const TEAM_MODELS = `/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/models`;
const PROJECT_MODELS = `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}/models`;
const TEST_PATH = '/gateway/api/model-credential-test';

// app/(console)/models/key-test.ts KEY_TEST_COPY. Copied, not imported: this file runs under plain Playwright.
const ANSWERED = 'Test: The server answered. It may not check the key for this test.';
const REJECTED = 'Test: The vendor rejected the key. Check that you copied all of it.';
const ADDRESS_REFUSED = 'Test: The gateway does not permit this address.';

const keyRow = (page: Page, name: string): Locator => page.getByTestId('model-key-row').filter({ has: page.getByText(name, { exact: true }) });

/** Fill and send the "Add a key" form. The provider is OpenAI: with no base URL the gateway asks the mock. */
async function addKey(page: Page, name: string, secret: string, baseUrl = ''): Promise<void> {
  await page.getByRole('button', { name: 'Add a key' }).click();
  const form = page.getByRole('form', { name: 'Add a key' });
  await form.getByLabel('Name').fill(name);
  await form.getByLabel('Provider').selectOption({ label: 'OpenAI' });
  await form.getByLabel('Base URL').fill(baseUrl);
  await form.getByLabel('Key', { exact: true }).fill(secret);
  await form.getByRole('button', { name: 'Save' }).click();
}

/**
 * The base64 forms that each text holds when it encodes `needle`, at each of the three byte
 * positions, without the characters that the neighbour bytes change. With the URL alphabet too.
 */
function base64Forms(needle: string): string[] {
  const length = Buffer.byteLength(needle);
  return [0, 1, 2].flatMap((offset) => {
    const encoded = Buffer.concat([Buffer.alloc(offset), Buffer.from(needle)]).toString('base64');
    const form = encoded.slice(Math.ceil((offset * 4) / 3), Math.floor(((offset + length) * 4) / 3));
    return [form, form.replaceAll('+', '-').replaceAll('/', '_')];
  });
}

async function open(page: Page, harness: PlaygroundHarness, path: string): Promise<void> {
  await page.goto(harness.url(path));
  await waitForHydration(page);
}

test('R35: an admin adds a key, a model and a grant', async ({ page, harness }) => {
  await signIn(page, harness, ORG_MODELS);
  const before = harness.mock.modelListRequests.length;

  await addKey(page, 'team-openai', E2E_TYPED_KEY);
  await expect(page.getByTestId('toast-region')).toContainText('Key saved.');
  await expect(keyRow(page, 'team-openai')).toContainText(ANSWERED);
  // The gateway sent the typed key: it opened the sealed blob of this key.
  expect(harness.mock.modelListRequests.slice(before).map((request) => request.authorization)).toEqual([`Bearer ${E2E_TYPED_KEY}`]);

  await page.getByRole('button', { name: 'Add a model' }).click();
  const form = page.getByRole('form', { name: 'Add a model' });
  await form.getByLabel('Name').fill('gpt-team');
  await form.getByLabel('Vendor key').selectOption({ label: 'team-openai (OpenAI)' });
  await form.getByLabel('Vendor model').fill('gpt-4o-mini');
  await form.getByLabel('Supported API').selectOption({ label: 'Chat Completions' });
  await form.getByLabel('Max output tokens').fill('4096');
  await form.getByLabel('Context window tokens').fill('128000');
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(page.getByTestId('toast-region')).toContainText('Model saved.');

  const row = page.getByTestId('model-row').filter({ has: page.getByText('gpt-team', { exact: true }) });
  await expect(row).toContainText('Chat Completions');
  // The default label holds the chosen one, so the row must not show the default.
  await expect(row).not.toContainText('Chat Completions and Responses');
  await row.getByRole('button', { name: 'Grants (0)' }).click();
  await row.getByLabel('Team or project').selectOption({ label: TEAM_NAME });
  await row.getByRole('button', { name: 'Grant', exact: true }).click();
  await expect(row.getByTestId('grant-result')).toContainText('Grant added.');
  await expect(row.getByTestId('grant-row')).toContainText(TEAM_NAME);

  await open(page, harness, TEAM_MODELS);
  const granted = page.getByTestId('models-granted');
  await expect(granted.getByRole('heading', { name: 'Granted to this team' })).toBeVisible();
  await expect(granted.getByTestId('granted-row').filter({ hasText: 'gpt-team' })).toContainText('Usable');
  await expect(page.getByTestId('models-available').getByTestId('available-row').filter({ hasText: 'gpt-team' })).toBeVisible();
});

test('R36: a wrong key shows the vendor refusal, and the key stays saved', async ({ page, harness }) => {
  await signIn(page, harness, ORG_MODELS);
  const before = harness.mock.modelListRequests.length;

  await addKey(page, 'wrong-openai', E2E_WRONG_KEY);
  await expect(page.getByTestId('toast-region')).toContainText('Key saved.');
  await expect(keyRow(page, 'wrong-openai')).toContainText(REJECTED);
  expect(harness.mock.modelListRequests.slice(before).map((request) => request.authorization)).toEqual([`Bearer ${E2E_WRONG_KEY}`]);

  await open(page, harness, ORG_MODELS);
  await expect(keyRow(page, 'wrong-openai')).toContainText('Active');
});

test('R37: a key of a team and a key of a project can be tested', async ({ page, harness }) => {
  await signIn(page, harness, TEAM_MODELS);
  await addKey(page, 'of-the-team', E2E_TYPED_KEY);
  await expect(keyRow(page, 'of-the-team')).toContainText(ANSWERED);

  await open(page, harness, PROJECT_MODELS);
  await addKey(page, 'of-the-project', E2E_TYPED_KEY);
  await expect(keyRow(page, 'of-the-project')).toContainText(ANSWERED);

  // A typed base URL: the mock is a plain http loopback address, and no private target permits it.
  // The gateway refuses it AFTER it opened the key, so the base URL is correct in the AAD too.
  const before = harness.mock.modelListRequests.length;
  await addKey(page, 'typed-address', E2E_TYPED_KEY, harness.mock.url);
  await expect(keyRow(page, 'typed-address')).toContainText(ADDRESS_REFUSED);
  expect(harness.mock.modelListRequests).toHaveLength(before);
});

test('R38: a key test that runs does not hold back other changes', async ({ page, harness }) => {
  await signIn(page, harness, ORG_MODELS);
  // The gateway ends the key test after 10 s. A run that is slower than that before release() fails
  // here with "No answer from the server", not with a timeout of Playwright.
  const release = harness.mock.holdModelList();
  const before = harness.mock.modelListRequests.length;

  await addKey(page, 'slow-openai', E2E_TYPED_KEY);
  await expect(page.getByTestId('toast-region')).toContainText('Key saved.');
  await expect(keyRow(page, 'slow-openai')).toContainText('Test: The test runs now.');
  // The test is at the vendor now.
  await expect.poll(() => harness.mock.modelListRequests.length).toBe(before + 1);

  const other = keyRow(page, E2E_CREDENTIAL_NAME);
  await other.getByRole('button', { name: 'Disable' }).click();
  await expect(page.getByTestId('key-result')).toContainText('Key disabled.');
  await expect(other).toContainText('Disabled');
  await expect(keyRow(page, 'slow-openai')).toContainText('Test: The test runs now.');

  release();
  await expect(keyRow(page, 'slow-openai')).toContainText(ANSWERED);
});

test('R39: the key never comes back', async ({ page, harness }) => {
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin && (url.pathname.startsWith('/gateway/orgs/') || url.searchParams.has('_rsc')));
  const urls: string[] = [];
  // The gateway writes to one output for all specs of the worker. The control reads only the part
  // of this spec. The leak search reads all of it.
  const gatewayStart = harness.gatewayOutput().length;
  page.on('request', (request) => urls.push(request.url()));
  await signIn(page, harness, ORG_MODELS);
  const documents: string[] = [];
  // The HTML of the page after each step, with the text of each result.
  const snapshot = async (): Promise<void> => {
    documents.push(await page.content());
  };
  const modelListBefore = harness.mock.modelListRequests.length;

  // Success.
  await addKey(page, 'leak-good', E2E_TYPED_KEY);
  await expect(keyRow(page, 'leak-good')).toContainText(ANSWERED);
  await snapshot();
  // A replace sends a second typed key.
  await page.getByRole('button', { name: 'Replace key leak-good', exact: true }).click();
  const replace = page.getByRole('form', { name: 'Replace key "leak-good"' });
  await replace.getByLabel('Key', { exact: true }).fill(E2E_SECOND_KEY);
  await replace.getByRole('button', { name: 'Save' }).click();
  await expect(replace).toHaveCount(0);
  await expect.poll(() => harness.mock.modelListRequests.length).toBe(modelListBefore + 2);
  await expect(keyRow(page, 'leak-good')).toContainText(ANSWERED);
  await snapshot();
  // The vendor refuses the key.
  await addKey(page, 'leak-wrong', E2E_WRONG_KEY);
  await expect(keyRow(page, 'leak-wrong')).toContainText(REJECTED);
  await snapshot();
  // The console refuses the form: the name exists.
  await addKey(page, 'leak-good', E2E_TYPED_KEY);
  const form = page.getByRole('form', { name: 'Add a key' });
  await expect(form).toContainText('This name already exists here.');
  await expect(form.getByLabel('Key', { exact: true })).toHaveValue('');
  await snapshot();
  // IAM refuses the form, so the request with the key reached IAM.
  await form.getByLabel('Name').fill('leak-refused');
  await form.getByLabel('Base URL').fill('https://llm.example.com/v1');
  await form.getByLabel('Key', { exact: true }).fill(E2E_TYPED_KEY);
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(form).toContainText('This address is not valid.');
  await expect(form.getByLabel('Key', { exact: true })).toHaveValue('');
  await snapshot();
  await form.getByRole('button', { name: 'Cancel' }).click();
  // A full load and a client-side navigation.
  await open(page, harness, ORG_MODELS);
  await snapshot();
  const rsc = page.waitForResponse((response) => (response.headers()['content-type'] ?? '').startsWith('text/x-component') && response.request().method() === 'GET');
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Overview', exact: true }).click();
  await rsc;

  const { seen, quiesced } = await scan.finish();
  expect(quiesced).toBe(true);
  // A body that was not read is not in the search, so it must be of a class that the scan knows.
  expect(seen.filter((response) => response.expectsBody && !response.bodyRead && !response.prefetchRsc && !response.redirect).map(describeUnread)).toEqual([]);
  expect(
    seen.some((response) => response.contentType.startsWith('text/html') && scanned(response)),
    'the scan read no HTML document with a body',
  ).toBe(true);
  expect(
    seen.some((response) => response.contentType.startsWith('text/x-component') && !response.action && scanned(response)),
    'the scan read no RSC payload with a body',
  ).toBe(true);

  // Each key reached the vendor, so there was something to leak.
  expect(harness.mock.modelListRequests.slice(modelListBefore).map((request) => request.authorization)).toEqual([`Bearer ${E2E_TYPED_KEY}`, `Bearer ${E2E_SECOND_KEY}`, `Bearer ${E2E_WRONG_KEY}`]);

  const sources: readonly (readonly [string, string])[] = [
    ...seen.map((response) => [`response ${response.method} ${response.url}`, response.text] as const),
    ...urls.map((url) => [`request URL`, url] as const),
    ...documents.map((html) => ['page', html] as const),
    ['console server output', harness.serverOutput()],
    ['gateway output', harness.gatewayOutput()],
  ];
  /** The names of the sources that hold `needle`: as it is, URL-encoded, in base64 or in hex. */
  const holding = (needle: string, searched: typeof sources = sources): string[] => {
    const exact = [needle, encodeURIComponent(needle), ...base64Forms(needle).flatMap((form) => [form, encodeURIComponent(form)])];
    const hex = Buffer.from(needle).toString('hex');
    return searched.filter(([, text]) => exact.some((form) => text.includes(form)) || text.toLowerCase().includes(hex)).map(([name]) => name);
  };

  for (const key of [E2E_TYPED_KEY, E2E_SECOND_KEY, E2E_WRONG_KEY]) {
    expect(holding(key)).toEqual([]);
    // The controls of the encoded forms: each one is found inside a longer encoded text.
    for (const prefix of ['', 'x', 'xy']) {
      const around = Buffer.from(`${prefix}${key}:end`);
      expect(holding(key, [['base64', `data ${around.toString('base64')} data`]])).toEqual(['base64']);
      expect(holding(key, [['base64url', around.toString('base64url')]])).toEqual(['base64url']);
      expect(holding(key, [['hex', `data ${around.toString('hex').toUpperCase()}`]])).toEqual(['hex']);
    }
  }

  // The controls: the same function finds what really is there, in each kind of source.
  expect(holding('leak-wrong').some((name) => name.startsWith('response POST'))).toBe(true);
  expect(holding('leak-wrong')).toContain('page');
  expect(holding(ORG_ID)).toContain('request URL');
  expect(holding('model-base-url-invalid')).toContain('console server output');
  expect(harness.gatewayOutput().slice(gatewayStart)).toContain('model credential test finished');
  // The key test answers are in the scan, with their bodies.
  expect(seen.filter((response) => new URL(response.url).pathname === TEST_PATH && response.bodyRead && response.body.includes('outcome'))).toHaveLength(3);
  expect(seen.filter((response) => response.action && response.bodyRead && response.body.length > 0).length).toBeGreaterThanOrEqual(5);
});

test('R53: an admin turns ask for usage on and off again', async ({ page, harness }) => {
  await signIn(page, harness, ORG_MODELS);
  await addKey(page, 'usage-openai', E2E_TYPED_KEY);
  await expect(keyRow(page, 'usage-openai')).toContainText(ANSWERED);

  await page.getByRole('button', { name: 'Add a model' }).click();
  const form = page.getByRole('form', { name: 'Add a model' });
  await form.getByLabel('Name').fill('gpt-usage');
  await form.getByLabel('Vendor key').selectOption({ label: 'usage-openai (OpenAI)' });
  await form.getByLabel('Vendor model').fill('gpt-4o-mini');
  await form.getByLabel('Max output tokens').fill('4096');
  await form.getByLabel('Context window tokens').fill('128000');
  await form.getByRole('checkbox', { name: 'Ask for usage in chat streams' }).check();
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(page.getByTestId('toast-region')).toContainText('Model saved.');

  const row = page.getByTestId('model-row').filter({ has: page.getByText('gpt-usage', { exact: true }) });
  await expect(row).toContainText('asks for usage');

  // A full load: the value comes from IAM and not from the state of the form.
  await open(page, harness, ORG_MODELS);
  await row.getByRole('button', { name: 'Edit gpt-usage', exact: true }).click();
  const edit = page.getByRole('form', { name: 'Edit "gpt-usage"' });
  const box = edit.getByRole('checkbox', { name: 'Ask for usage in chat streams' });
  await expect(box).toBeChecked();
  await box.uncheck();
  await edit.getByRole('button', { name: 'Save' }).click();
  await expect(edit).toHaveCount(0);

  await open(page, harness, ORG_MODELS);
  await expect(row).toBeVisible();
  await expect(row).not.toContainText('asks for usage');
});
