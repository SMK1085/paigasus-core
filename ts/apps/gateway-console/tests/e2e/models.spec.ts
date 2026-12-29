// SPDX-License-Identifier: Apache-2.0
//
// The Models tab without the real gateway (SMA-1019 spec § 5.2): what a member sees, an IAM with no
// model registry, and a URL that pairs an organization with a team of another one. The flows with
// the key test are in playground-models.spec.ts, which runs the real gateway binary. The fake IAM is
// not Cedar: the member row proves what the console shows for a person with `ReadModels` only.
import { signIn, waitForHydration } from './support/login';
import { expect, test } from './support/harness';
import { E2E_CREDENTIAL_NAME, E2E_MODEL } from './support/model-routes';
import { ORG_ID, ORG_NAME, PROJECT_ID, TEAM_ID, TEAM_NAME } from './support/world';

const ORG_MODELS = `/gateway/orgs/${ORG_ID}/models`;
const TEAM_MODELS = `/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/models`;
const PROJECT_MODELS = `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}/models`;
const OTHER_ORG_ID = '0190a100-0000-7000-8000-0000000000ff';

test('R32: a member sees the models, and no keys and no controls', async ({ page, harness }) => {
  harness.useWorld({ seedModels: true, allow: ['ReadModels'] });
  const keyReads = harness.iam.callsTo('models.listModelCredentials').length;
  await signIn(page, harness, ORG_MODELS);

  const models = page.getByTestId('models');
  await expect(models.getByTestId('model-row')).toContainText(E2E_MODEL);
  await expect(page.getByTestId('models-available').getByTestId('available-row')).toContainText(E2E_MODEL);
  for (const path of [ORG_MODELS, TEAM_MODELS, PROJECT_MODELS]) {
    await page.goto(harness.url(path));
    // The buttons exist only after hydration. Before it, "no buttons" is true for each person.
    await waitForHydration(page);
    await expect(page.getByTestId('models-available')).toBeVisible();
    await expect(page.getByTestId('model-keys')).toHaveCount(0);
    // The sort headers of the tables are buttons too, and they change nothing.
    await expect(page.getByTestId('models-page').locator('button:not(th button)')).toHaveCount(0);
    await expect(page.getByTestId('models-page')).not.toContainText(E2E_CREDENTIAL_NAME);
  }
  // The keys are not read at all (spec § 5.2, C10).
  expect(harness.iam.callsTo('models.listModelCredentials')).toHaveLength(keyReads);
});

test('R33: an IAM without models explains it', async ({ page, harness }) => {
  harness.useWorld({ iamDescriptor: { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar', 'iam.apikeys'] } });
  const modelCalls = (): number => harness.iam.calls.filter((call) => call.method.startsWith('models.')).length;
  const before = modelCalls();
  await signIn(page, harness, ORG_MODELS);

  await expect(page.getByTestId('models-page')).toContainText('Models are not enabled on this IAM.');
  await expect(page.getByTestId('models-page')).toContainText('section 3.1 of the model credentials runbook');
  for (const section of ['model-keys', 'models', 'models-available']) await expect(page.getByTestId(section)).toHaveCount(0);
  expect(modelCalls()).toBe(before);
});

test('R34: a team URL with another organization is not found', async ({ page, harness }) => {
  harness.useWorld({ seedModels: true });
  await signIn(page, harness, ORG_MODELS);
  const modelCalls = (): number => harness.iam.calls.filter((call) => call.method.startsWith('models.')).length;
  const before = modelCalls();

  const response = await page.goto(harness.url(`/gateway/orgs/${OTHER_ORG_ID}/teams/${TEAM_ID}/models`));

  expect(response?.status()).toBe(404);
  await expect(page.getByTestId('models-page')).toHaveCount(0);
  await expect(page.locator('body')).not.toContainText(TEAM_NAME);
  await expect(page.locator('body')).not.toContainText(ORG_NAME);
  expect(modelCalls()).toBe(before);
});
