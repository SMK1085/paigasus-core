// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The decision trace export form (SMA-802 spec § 5.9). fetch is stubbed. URL.createObjectURL and the
// anchor click are stubbed too: jsdom has the first not at all and navigates on the second.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { DECISION_TRACE_PATH, DecisionTraceForm } from '../../app/_components/decision-trace-form';
import { FORBIDDEN_MESSAGE } from '../../app/_components/decision-trace-file';

const ORG = '0190a100-0000-7000-8000-0000000000e1';
const FILE = `decision-trace-${ORG}-20261101T000000Z-20261108T000000Z.trace`;

let blobs: Blob[];
let downloads: string[];

beforeEach(() => {
  blobs = [];
  downloads = [];
  // Defined on the real URL class: replacing the whole global breaks jsdom's own URL use.
  Object.defineProperty(URL, 'createObjectURL', {
    configurable: true,
    writable: true,
    value: (blob: Blob) => {
      blobs.push(blob);
      return 'blob:test';
    },
  });
  Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, writable: true, value: () => undefined });
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    downloads.push(this.download);
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const ok = (over: Record<string, unknown> = {}): Response =>
  Response.json({
    org: ORG,
    since: '2026-11-01T00:00:00Z',
    until: '2026-11-08T00:00:00Z',
    lines: 2,
    skipped: { 'no-decision': 3 },
    summary: ['2 lines'],
    warnings: ['recent data'],
    trace: 'a\nb\n',
    ...over,
  });

async function submit(): Promise<void> {
  const user = userEvent.setup();
  fireEvent.change(screen.getByLabelText('From (UTC)'), { target: { value: '2026-11-01T00:00' } });
  fireEvent.change(screen.getByLabelText('To (UTC)'), { target: { value: '2026-11-08T00:00' } });
  await user.click(screen.getByRole('button', { name: 'Export trace' }));
}

describe('DecisionTraceForm', () => {
  it('saves the trace and shows the counts and the warnings', async () => {
    const fetchMock = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>(() => Promise.resolve(ok()));
    vi.stubGlobal('fetch', fetchMock);
    render(<DecisionTraceForm orgId={ORG} />);
    fireEvent.change(screen.getByLabelText('Principal (optional)'), { target: { value: ' alice ' } });
    await submit();
    expect((await screen.findByTestId('decision-trace-lines')).textContent).toBe('2 lines exported');
    expect(screen.getByTestId('decision-trace-file-name').textContent).toBe(FILE);
    expect(screen.getByTestId('decision-trace-skipped').textContent).toBe('Skipped: no-decision 3');
    expect(screen.getByTestId('decision-trace-summary').textContent).toContain('2 lines');
    expect(screen.getByTestId('decision-trace-warnings').textContent).toContain('recent data');
    expect(downloads).toEqual([FILE]);
    expect(await blobs[0]?.text()).toBe('a\nb\n');
    const [url, init] = fetchMock.mock.calls[0] ?? [];
    expect(url).toBe(DECISION_TRACE_PATH);
    expect(JSON.parse(init?.body as string)).toEqual({ org: ORG, since: '2026-11-01T00:00:00Z', until: '2026-11-08T00:00:00Z', principal: 'alice' });
  });

  it('labels the key filter as an API key ID', () => {
    render(<DecisionTraceForm orgId={ORG} />);
    expect(screen.getByLabelText('API key ID (optional)')).toBeTruthy();
    expect(screen.queryByLabelText('API key (optional)')).toBeNull();
  });

  it('an_empty_trace_saves_an_empty_file', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(ok({ lines: 0, skipped: {}, summary: [], warnings: [], trace: '' })));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    expect((await screen.findByTestId('decision-trace-lines')).textContent).toBe('0 lines exported');
    expect(blobs).toHaveLength(1);
    expect(blobs[0]?.size).toBe(0);
    expect(downloads).toEqual([FILE]);
  });

  it('save again saves the same Blob', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(ok()));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    await userEvent.setup().click(await screen.findByRole('button', { name: 'Save again' }));
    expect(blobs).toHaveLength(2);
    expect(blobs[1]).toBe(blobs[0]);
    expect(downloads).toEqual([FILE, FILE]);
  });

  it('shows the permission message for the AuthzDenied code on 403', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(Response.json({ error: { message: 'denied', rawReason: 'insufficient-permissions', correlationId: 'cid-1' } }, { status: 403 })));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    const error = await screen.findByTestId('decision-trace-error');
    expect(error.textContent).toContain(FORBIDDEN_MESSAGE);
    expect(error.getAttribute('data-correlation-id')).toBe('cid-1');
    expect(downloads).toEqual([]);
  });

  it('shows the gateway message for another 403, and no relogin for a gateway 401', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(Response.json({ error: { message: 'key scope', rawReason: 'decision-export-key-scope' } }, { status: 403 })));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    expect((await screen.findByTestId('decision-trace-error')).textContent).toBe('key scope');
    cleanup();
    vi.stubGlobal('fetch', () => Promise.resolve(Response.json({ error: { message: 'DPoP is not supported', rawReason: 'decision-export-dpop-unsupported' } }, { status: 401 })));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    const error = await screen.findByTestId('decision-trace-error');
    expect(error.textContent).toBe('DPoP is not supported');
    expect(screen.queryByRole('link', { name: 'Sign in again' })).toBeNull();
  });

  it('offers a sign-in link only for the BFF session-expired 401', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(Response.json({ error: { message: 'The session has ended.', rawReason: null } }, { status: 401 })));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    await screen.findByTestId('decision-trace-error');
    expect(screen.getByRole('link', { name: 'Sign in again' }).getAttribute('href')).toBe('/gateway/auth/login');
  });

  it('shows the gateway message on 400, 413 and 429', async () => {
    for (const [status, message] of [
      [400, 'The range is not valid.'],
      [413, 'The export is too large.'],
      [429, 'Too many exports.'],
    ] as const) {
      vi.stubGlobal('fetch', () => Promise.resolve(Response.json({ error: { message, rawReason: 'x' } }, { status })));
      render(<DecisionTraceForm orgId={ORG} />);
      await submit();
      expect((await screen.findByTestId('decision-trace-error')).textContent).toBe(message);
      cleanup();
    }
  });

  it('disables the button while the request runs', async () => {
    let finish: (response: Response) => void = () => undefined;
    vi.stubGlobal('fetch', () => new Promise<Response>((resolve) => (finish = resolve)));
    render(<DecisionTraceForm orgId={ORG} />);
    await submit();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Export trace' }).disabled).toBe(true);
    finish(ok());
    await screen.findByTestId('decision-trace-lines');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Export trace' }).disabled).toBe(false);
  });
});
