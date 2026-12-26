// SPDX-License-Identifier: Apache-2.0
//
// SMA-972: the rollback. After `run.sh upgrade c`, IAM serves gRPC in plain text again, and the IAM
// console calls it with http and without a CA. The page renders "Your organizations" only when IAM
// answered WhoAmI for the access token. A failed call renders the page error instead.
import { expect, test } from '@playwright/test';
import { loginAt } from '../support/login';

test('SMA-972: with TLS off again, a login loads the organizations of the IAM console', async ({ page }) => {
  await loginAt(page, '/iam/orgs');
  await expect(page.getByTestId('page-error'), 'the IAM console shows an error: it cannot call IAM in plain text').toHaveCount(0);
  await expect(page.getByRole('heading', { level: 1, name: 'Your organizations' })).toBeVisible();
});
