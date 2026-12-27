// SPDX-License-Identifier: Apache-2.0
//
// SMA-972: the gateway console reaches IAM over TLS. The overview makes its IAM gRPC calls through
// myScopes(), and a failed call fails neither the page nor the header, so a 200 proves nothing. Only
// "Your projects" shows the result: after a successful WhoAmI it holds a list, or the text "No team or
// project scopes". After a failed one it holds "Your teams and projects could not be loaded.".
//
// The check takes both good states, so it does not depend on what another spec made for this user.
import { expect, test } from '@playwright/test';
import { loginAt } from '../support/login';

test('SMA-972: the gateway console loads the scopes of the user, with IAM behind TLS', async ({ page }) => {
  await loginAt(page, '/gateway/overview');
  const projects = page.getByTestId('your-projects');
  await expect(projects).toBeVisible();
  await expect(projects.getByText('could not be loaded'), 'the gateway console cannot call IAM over gRPC (WhoAmI failed)').toHaveCount(0);
  await expect(
    projects
      .getByRole('listitem')
      .or(projects.getByText('No team or project scopes', { exact: true }))
      .first(),
  ).toBeVisible();
});
