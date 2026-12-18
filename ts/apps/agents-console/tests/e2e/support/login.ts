// SPDX-License-Identifier: Apache-2.0
import { expect, type Page, type Request, type Response } from '@playwright/test';
import type { Harness } from './harness';
import { waitForHydration } from './hydration';

export type SignedIn = { readonly accessToken: string; readonly refreshToken: string; readonly response: Response };

// waitForHydration has its own module, so it has no RUNTIME @playwright/test import and a vitest unit
// test can drive it (tests/unit/hydration.test.ts). The specs import it from this file.
export { waitForHydration } from './hydration';

/**
 * Open `path` with no session and follow the whole login: proxy -> /agents/auth/login -> the fake IdP
 * (it approves at once) -> /agents/auth/callback -> `path`. Every hop is an HTTP redirect, so one
 * page.goto() follows all of them. It must be a navigation: /auth/login refuses a request whose
 * Sec-Fetch-Mode is not `navigate`. Returns the tokens that the IdP issued for THIS login, after the
 * page hydrated.
 */
export async function signIn(page: Page, harness: Pick<Harness, 'idp' | 'url'>, path = '/agents/overview'): Promise<SignedIn> {
  const before = harness.idp.issued.length;
  const response = await page.goto(harness.url(path));
  if (response === null) throw new Error(`page.goto(${path}) returned no response`);
  expect(new URL(page.url()).pathname).toBe(path);
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();
  await waitForHydration(page);
  const issued = harness.idp.issued.slice(before);
  expect(issued).toHaveLength(1);
  const [tokens] = issued;
  if (tokens === undefined) throw new Error('the fake IdP issued no token for this login');
  return { accessToken: tokens.accessToken, refreshToken: tokens.refreshToken, response };
}

/** Every hop of the navigation that produced `response`, first hop first. */
export async function redirectChain(response: Response): Promise<{ readonly url: URL; readonly status: number }[]> {
  const chain: { url: URL; status: number }[] = [];
  let request: Request | null = response.request();
  while (request !== null) {
    const hop = await request.response();
    chain.unshift({ url: new URL(request.url()), status: hop?.status() ?? 0 });
    request = request.redirectedFrom();
  }
  return chain;
}
