// SPDX-License-Identifier: Apache-2.0
//
// The second read of a static file in the response scan (SMA-1069), with a fake page: a real browser drops
// a body only now and then. tests/e2e/response-scan.spec.ts of agents-console has the waits in a real browser.
import { EventEmitter } from 'node:events';
import type { Page } from '@playwright/test';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { startResponseScan } from '../../testing/response-scan';

const STATIC = 'https://x.test/agents/_next/static/chunks/a1.js';
afterEach(() => vi.restoreAllMocks());

type Again = () => Promise<{ status(): number; body(): Promise<Buffer> }>;
/** One response whose body the browser dropped, and `again` as the answer of the second read. */
async function scanOne(url: string, again: Again, over: { readonly status?: number; readonly method?: string } = {}) {
  const get = vi.fn(again);
  const page = Object.assign(new EventEmitter(), { route: () => Promise.resolve(), request: { get } });
  const scan = await startResponseScan(page as unknown as Page, () => true);
  const request = { method: () => over.method ?? 'GET', url: () => url, headers: () => ({}), allHeaders: () => Promise.resolve({}), resourceType: () => 'script' };
  page.emit('request', request);
  page.emit('response', {
    request: () => request,
    url: () => url,
    status: () => over.status ?? 200,
    allHeaders: () => Promise.resolve({ 'content-type': 'text/javascript' }),
    body: () => Promise.reject(new Error('No resource with given identifier found\nCall log: more')),
  });
  const { seen } = await scan.finish();
  return { seen: seen[0], get };
}
const ok: Again = () => Promise.resolve({ status: () => 200, body: () => Promise.resolve(Buffer.from('a SECRET b')) });

describe('a body that the browser dropped', () => {
  it('is read again for a static file, so the scan searches it, and the log has the short reason', async () => {
    const log = vi.spyOn(console, 'log').mockImplementation(() => undefined);
    const { seen, get } = await scanOne(STATIC, ok);
    expect(get).toHaveBeenCalledWith(STATIC, { maxRedirects: 0 });
    expect(seen).toMatchObject({ bodyRead: true, body: 'a SECRET b', errorName: null });
    expect(seen?.text).toContain('SECRET');
    expect(log).toHaveBeenCalledExactlyOnceWith('leak scan: read /agents/_next/static/chunks/a1.js again: No resource with given identifier found');
  });

  it.each<[string, Again]>([
    ['fails', () => Promise.reject(new Error('refused'))],
    ['has a different status', () => Promise.resolve({ status: () => 404, body: () => Promise.resolve(Buffer.from('gone')) })],
  ])('stays unread when the second read %s', async (_name, again) => {
    vi.spyOn(console, 'log').mockImplementation(() => undefined);
    expect((await scanOne(STATIC, again)).seen).toMatchObject({ bodyRead: false, body: '', errorName: 'Error' });
  });

  it.each([
    ['a page', 'https://x.test/agents/orgs/1', {}],
    ['a path that only names the folder in its query', 'https://x.test/agents/orgs?x=/_next/static/a.js', {}],
    ['a POST', STATIC, { method: 'POST' }],
    ['an error status', STATIC, { status: 500 }],
  ])('stays unread for %s, with no second request', async (_name, url, over) => {
    const { seen, get } = await scanOne(url, ok, over);
    expect(get).not.toHaveBeenCalled();
    expect(seen).toMatchObject({ bodyRead: false, errorName: 'Error' });
  });
});
