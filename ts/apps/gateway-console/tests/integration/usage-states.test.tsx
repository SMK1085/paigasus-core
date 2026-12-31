// SPDX-License-Identifier: Apache-2.0
//
// Every load state of a usage page, crossed with the view of the caller and with a team or a project
// in the URL (SMA-1149). The fake UsageService selects the view as the gateway does: it authorizes
// the scope first, and only then it can fail.
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn } from '@paigasus/console-core';
import { startFakeUsage, usageError, type FakeUsage, type FakeUsageHandlers } from '@paigasus/console-core/testing';
import { createUsageClient, disposeTransports } from '@paigasus/sdk/usage';
import { UsageVisibility } from '@paigasus/sdk/usage/types';
import { UsageFrame } from '../../app/(console)/usage/frame';
import { loadUsage, type UsageLoad, type UsageScope } from '../../app/(console)/usage/load';
import { IDS } from './support';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

const ORG: UsageScope = { kind: 'organization', orgId: IDS.orgA };
const ORG_PRN = organizationPrn(IDS.orgA);
const NOW = new Date('2026-12-31T23:30:00Z');
const MEMBER_LINE = 'You see your own calls. Calls of API keys are not included.';
const LISTS_LINE = 'The filter lists are not available. Try again in a moment.';

// nodeAdmin: an administrator of the team and of the project who is only a member of the organization.
type Role = 'admin' | 'member' | 'nodeAdmin' | 'nobody';
type Url = 'none' | 'team' | 'project';
type State = 'ok' | 'refused' | 'report-failed' | 'facets-failed' | 'both-failed' | 'not-found' | 'absent';

let usage: FakeUsage;

beforeAll(async () => {
  usage = await startFakeUsage();
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
});

beforeEach(() => {
  usage.calls.length = 0;
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

function gateway(role: Role, state: State, failScope: 'none' | 'node-facets' = 'none'): FakeUsageHandlers {
  const view = (scopePrn: string): UsageVisibility => {
    const org = scopePrn === ORG_PRN;
    if (role === 'nobody' || (role === 'member' && !org)) throw usageError(Code.PermissionDenied, 'forbidden');
    if (state === 'not-found') throw usageError(Code.NotFound, 'not-found');
    return role === 'admin' || (role === 'nodeAdmin' && !org) ? UsageVisibility.SCOPE : UsageVisibility.OWN;
  };
  const down = (): never => {
    throw usageError(Code.Unavailable, 'store-unavailable');
  };
  return {
    getUsageReport: (request) => {
      const visibility = view(request.scopePrn);
      if (state === 'report-failed' || state === 'both-failed') down();
      return { visibility, totals: { requests: 1n } };
    },
    listUsageFacets: (request) => {
      const visibility = view(request.scopePrn);
      if (state === 'facets-failed' || state === 'both-failed') down();
      if (failScope === 'node-facets' && request.scopePrn !== ORG_PRN) down();
      const name = visibility === UsageVisibility.OWN ? 'own-model' : request.scopePrn === ORG_PRN ? 'org-model' : 'node-model';
      return { visibility, models: [{ id: 'm', name }] };
    },
  };
}

const QUERY: Record<Url, Record<string, string>> = { none: {}, team: { team: IDS.teamA1 }, project: { project: IDS.projectA1 } };
const BAD_DATES = { range: 'custom', from: '2026-03-02', to: '2026-03-01' };

async function run(state: State, role: Role, url: Url, failScope: 'none' | 'node-facets' = 'none'): Promise<{ load: UsageLoad; html: string; calls: string }> {
  usage.setHandlers(gateway(role, state, failScope));
  const load = await loadUsage({ state: state === 'absent' ? 'absent' : 'available', client: createUsageClient({ baseUrl: usage.grpcUrl }, { bearer: 'tok' }), options: {}, now: NOW }, ORG, {
    ...QUERY[url],
    ...(state === 'refused' ? BAD_DATES : {}),
  });
  // R: the report. F: the lists of the page scope. f: the lists of the team or the project.
  const calls = usage.calls
    .map((call) => (call.method === 'GetUsageReport' ? 'R' : call.request.scopePrn === ORG_PRN ? 'F' : 'f'))
    .sort()
    .join('');
  if (load.kind === 'unavailable' || load.kind === 'page-error') return { load, html: '', calls };
  const frame = await UsageFrame({ load, path: '/gateway/orgs/x/usage', page: 'usage', children: () => null });
  const html = renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {frame}
    </ZoneProvider>,
  );
  return { load, html, calls };
}

/** The fields that only an administrator gets. */
const fields = (html: string): string[] => ['calls', 'team', 'project', 'key'].filter((name) => html.includes(`name="${name}"`));
const ADMIN = ['calls', 'team', 'project', 'key'];

type Expected = { kind: UsageLoad['kind']; calls: string; fields?: string[]; member?: boolean; lists?: boolean };
type Row = readonly [State, Role, Url, Expected];

/** The team or the project of the URL: an unknown view keeps the field of a value that is set. */
const kept = (url: Url): string[] => (url === 'none' ? [] : [url]);
const view = (kind: UsageLoad['kind'], calls: string, admin: boolean, lists = false): Expected => ({ kind, calls, fields: admin ? ADMIN : [], member: !admin, lists });
const unknown = (url: Url): Expected => ({ kind: 'section-error', calls: 'FR', fields: kept(url), member: false, lists: true });
const error = (calls: string): Expected => ({ kind: 'page-error', calls });

const URLS: readonly Url[] = ['none', 'team', 'project'];
const ROWS: readonly Row[] = URLS.flatMap((url): Row[] => {
  const node = url !== 'none';
  return [
    ['ok', 'admin', url, view('ok', 'FR', true)],
    ['ok', 'member', url, node ? error('FR') : view('ok', 'FR', false)],
    ['ok', 'nodeAdmin', url, node ? view('ok', 'FRf', true) : view('ok', 'FR', false)],
    ['ok', 'nobody', url, error('FR')],
    ['refused', 'admin', url, view('refused', 'F', true)],
    ['refused', 'member', url, view('refused', node ? 'Ff' : 'F', false)],
    ['refused', 'nodeAdmin', url, view('refused', node ? 'Ff' : 'F', node)],
    ['refused', 'nobody', url, error('F')],
    ['report-failed', 'admin', url, view('section-error', 'FR', true)],
    ['report-failed', 'member', url, node ? error('FR') : view('section-error', 'FR', false)],
    ['report-failed', 'nodeAdmin', url, node ? view('section-error', 'FRf', true) : view('section-error', 'FR', false)],
    ['report-failed', 'nobody', url, error('FR')],
    ['facets-failed', 'admin', url, view('ok', 'FR', true, true)],
    ['facets-failed', 'member', url, node ? error('FR') : view('ok', 'FR', false, true)],
    ['facets-failed', 'nodeAdmin', url, view('ok', 'FR', node, true)],
    ['facets-failed', 'nobody', url, error('FR')],
    ['both-failed', 'admin', url, unknown(url)],
    ['both-failed', 'member', url, node ? error('FR') : unknown(url)],
    ['both-failed', 'nodeAdmin', url, unknown(url)],
    ['both-failed', 'nobody', url, error('FR')],
    ['not-found', 'admin', url, error('FR')],
    ['absent', 'admin', url, { kind: 'unavailable', calls: '' }],
    ['absent', 'member', url, { kind: 'unavailable', calls: '' }],
  ];
});

describe('each load state, view and URL', () => {
  it.each(ROWS)('%s, %s, %s in the URL', async (state, role, url, expected) => {
    const { load, html, calls } = await run(state, role, url);
    expect({ kind: load.kind, calls }).toEqual({ kind: expected.kind, calls: expected.calls });
    if (expected.fields === undefined) return;
    expect({ fields: fields(html), member: html.includes(MEMBER_LINE), lists: html.includes(LISTS_LINE) }).toEqual({ fields: expected.fields, member: expected.member, lists: expected.lists });
  });
});

describe('the lists of a team or a project', () => {
  it.each(['team', 'project'] as const)('come from the scope of the report when the two views differ (%s)', async (url) => {
    const { html } = await run('ok', 'nodeAdmin', url);
    expect(html).toContain('node-model');
    expect(html).not.toContain('own-model');
  });

  it('show no list of the own view when the second call fails', async () => {
    const { html, calls } = await run('ok', 'nodeAdmin', 'team', 'node-facets');
    expect(calls).toBe('FRf');
    expect(html).not.toContain('own-model');
    expect(html).toContain(LISTS_LINE);
    expect(fields(html)).toEqual(ADMIN);
  });

  it('keep the lists of the organization for an administrator of the organization', async () => {
    const { html } = await run('ok', 'admin', 'team');
    expect(html).toContain('org-model');
  });

  it('use the last 90 days when the range is refused', async () => {
    await run('refused', 'admin', 'none');
    expect(usage.calls[0]?.request).toMatchObject({ since: { seconds: BigInt(Date.parse('2026-10-03T00:00:00Z') / 1000) }, until: { seconds: BigInt(Date.parse('2027-01-01T00:00:00Z') / 1000) } });
  });
});
