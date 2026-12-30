// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The Tools link and the Tools panel in the service-account panel (SMA-917). Each case renders the
// real frame, section and panel. The tool grant stub actions are real functions, and each pending
// one is resolved inside act() before the test ends, because React blocks later transitions otherwise.
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import { TOOLS_COPY, ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { ActionState, FormAction, ToolGrantOk, ToolGrantView } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { ServiceAccountFrame } from '../../app/_components/service-account-frame';
import { ServiceAccountSection } from '../../app/_components/service-account-section';
import type { ApiKeyRowView, KeyToolsView, SectionOk, ServiceAccountActions, ServiceAccountRowView } from '../../app/(console)/service-accounts/view';

// The mock keeps `aria-label`, which the real Link passes to the anchor.
vi.mock('next/link', () => ({
  default: ({ href, children, 'aria-label': label }: { href: string; children?: ReactNode; 'aria-label'?: string }) => (
    <a href={href} aria-label={label}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/0190a100-0000-7000-8000-00000000000a' }));

let errorSpy: MockInstance<typeof console.error>;

beforeEach(() => {
  errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
});

afterEach(() => {
  cleanup();
  try {
    expect(errorSpy).not.toHaveBeenCalled();
  } finally {
    errorSpy.mockRestore();
  }
});

const ORG_ID = '0190a100-0000-7000-8000-00000000000a';
const OWNER = `prn:pgs:iam:::organization/${ORG_ID}`;
const PATH = `/gateway/orgs/${ORG_ID}`;
const SA_ID = '0190a1e5-0000-7000-8000-0000000000a1';
const SA_PRN = `prn:pgs:iam:::principal/${SA_ID}`;
const TOKEN = 'pgs_unit_0123456789abcdef0123456789abcdef';
const ACCOUNT: ServiceAccountRowView = { prn: SA_PRN, id: SA_ID, name: 'ci-bot', created: Date.parse('2026-09-18T10:00:00Z'), active: true };

function key(id: string, prefix: string, tools: boolean): ApiKeyRowView {
  return { id, prefix, status: 'active', created: Date.parse('2026-09-18T10:00:00Z'), expires: null, lastUsed: null, otherScope: null, scopePrn: OWNER, tools };
}

const KEY_A = key('key-a', 'pgs_unit_aaa', true);
const KEY_B = key('key-b', 'pgs_unit_bbb', false);

function toolView(overrides: Partial<ToolGrantOk> = {}): ToolGrantOk {
  return {
    kind: 'ok',
    subject: { kind: 'key', id: 'key-a' },
    restricted: true,
    revision: '3',
    names: [{ name: 'files.read', state: 'effective', blockedAt: null }],
    parentEffective: [
      { name: 'files.read', newNotSelected: false },
      { name: 'web.fetch', newNotSelected: false },
    ],
    setBy: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1',
    setByLabel: 'Ada',
    setAtLevel: 'team',
    updatedAt: '2026-12-17',
    canManage: true,
    enforcement: 'enforced',
    ...overrides,
  };
}

function loaded(view: ToolGrantView = toolView()): KeyToolsView {
  return { kind: 'loaded', keyId: 'key-a', prefix: 'pgs_unit_aaa', view };
}

function section(overrides: Partial<SectionOk> = {}, tools: KeyToolsView = { kind: 'none' }, rows: readonly ApiKeyRowView[] = [KEY_A, KEY_B], keyOffset = 0): SectionOk {
  return {
    kind: 'ok',
    ownerPrn: OWNER,
    readOnly: null,
    rows: [ACCOUNT],
    page: { offset: 0, nextOffset: 50 },
    canCreate: true,
    selected: {
      kind: 'ok',
      account: ACCOUNT,
      modelCalls: 'yes',
      keys: { kind: 'ok', rows, page: { offset: keyOffset, nextOffset: 50 + keyOffset } },
      controls: { allow: true, issue: true, revoke: true, archive: true },
      tools,
    },
    sa: SA_ID,
    saOffset: 0,
    keyOffset,
    ...overrides,
  };
}

const ok: FormAction = () => Promise.resolve({ ok: true });

type Deferred = { readonly promise: Promise<ActionState>; resolve(value: ActionState): void; reject(reason: unknown): void };

function deferred(): Deferred {
  let resolve!: (value: ActionState) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<ActionState>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function actions(save: FormAction = ok, inherit: FormAction = ok): ServiceAccountActions {
  return {
    create: () => Promise.resolve({ kind: 'created', saPrn: SA_PRN, granted: true }),
    allow: ok,
    issue: () => Promise.resolve({ ok: true, token: TOKEN, prefix: 'pgs_unit_new' }),
    revoke: ok,
    archive: ok,
    tools: { save, inherit },
  };
}

function ui(v: SectionOk, a: ServiceAccountActions = actions()): ReactNode {
  return (
    <ToastProvider>
      <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
        <ServiceAccountFrame key={v.ownerPrn} path={PATH} saOffset={v.saOffset}>
          <ServiceAccountSection ownerKind="organization" path={PATH} view={v} actions={a} />
        </ServiceAccountFrame>
      </ZoneProvider>
    </ToastProvider>
  );
}

async function refresh(rerender: (node: ReactNode) => void, node: ReactNode): Promise<void> {
  await act(() => {
    rerender(node);
    return Promise.resolve();
  });
}

function hrefOf(name: string): string {
  const el = screen.getByRole('link', { name });
  const href = el.getAttribute('href');
  if (href === null) throw new Error('no href');
  return href;
}

const PERMISSION_ERROR: PaigasusError = {
  presentation: 'conflict',
  domain: null,
  reason: null,
  rawReason: null,
  rawDomain: null,
  message: 'IAM text that must never show',
  correlationId: 'corr-unit-tools',
  requestId: null,
  retryable: false,
  metadata: {},
  transport: { kind: 'http', status: 409 },
};

// The token shows one commit before the issue transition ends. A click in that gap makes React suspend
// inside the act() of the click. That act() is not awaited, so it drops the render of the next action
// for ever. Only act() does this: a browser has no act queue. So wait until the section is not busy.
async function openTokenPanel(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(within(screen.getByTestId('sa-panel')).getByRole('button', { name: 'Issue key' }));
  await waitFor(() => {
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    // Revoke reads only `busy`.
    for (const revoke of within(screen.getByTestId('sa-panel')).getAllByRole<HTMLButtonElement>('button', { name: 'Revoke' })) expect(revoke.disabled).toBe(false);
  });
}

describe('the Tools link of a key', () => {
  it('shows_a_tools_link_per_key_with_tools_true', async () => {
    await act(() => {
      render(ui(section()));
      return Promise.resolve();
    });
    expect(screen.getByRole('link', { name: 'Tools of key pgs_unit_aaa' })).toBeDefined();
    expect(screen.queryByRole('link', { name: 'Tools of key pgs_unit_bbb' })).toBeNull();
  });

  it('the_tools_link_keeps_sa_and_offsets', async () => {
    await act(() => {
      render(ui(section({ saOffset: 50 }, { kind: 'none' }, [KEY_A], 50)));
      return Promise.resolve();
    });
    const url = new URL(hrefOf('Tools of key pgs_unit_aaa'), 'http://x');
    // The zone link drops the zone prefix of the path.
    expect(url.pathname).toBe(`/orgs/${ORG_ID}`);
    expect(url.searchParams.get('sa')).toBe(SA_ID);
    expect(url.searchParams.get('saOffset')).toBe('50');
    expect(url.searchParams.get('keyOffset')).toBe('50');
    expect(url.searchParams.get('tools')).toBe('key-a');
  });

  it('the_pager_and_select_links_drop_the_tools_param', async () => {
    await act(() => {
      render(ui(section({ saOffset: 50 }, loaded(), [KEY_A], 50)));
      return Promise.resolve();
    });
    // The panel shows, so `tools` is set on the page now. No link except "Tools" may carry it.
    const others = screen.getAllByRole('link').filter((el) => !(el.getAttribute('aria-label') ?? '').startsWith('Tools of key'));
    expect(others.length).toBeGreaterThan(0);
    for (const el of others) expect(el.getAttribute('href') ?? '').not.toContain('tools=');
    expect(screen.getByRole('link', { name: 'Select ci-bot' })).toBeDefined();
    const key = screen.getByRole('navigation', { name: 'API key pages' });
    expect(within(key).getAllByRole('link').length).toBe(2);
  });
});

describe('the Tools panel', () => {
  it('renders_the_tool_grant_panel_for_a_loaded_key', async () => {
    await act(() => {
      render(ui(section({}, loaded())));
      return Promise.resolve();
    });
    const panel = screen.getByTestId('tool-grant-panel');
    expect(within(panel).getByRole('heading', { level: 3, name: /^Tools of key/ }).textContent).toBe('Tools of key pgs_unit_aaa');
    expect(within(panel).getByRole('button', { name: TOOLS_COPY.save })).toBeDefined();
  });

  it('the_panel_key_is_the_key_id_and_not_the_revision', async () => {
    const user = userEvent.setup();
    const { rerender } = render(ui(section({}, loaded(toolView({ revision: '3' })))));
    await act(() => Promise.resolve());
    const before = screen.getByTestId('tool-grant-panel');
    await user.click(within(before).getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByText(TOOLS_COPY.saved);
    // The accepted write gives a new revision. The page renders again with it.
    await refresh(rerender, ui(section({}, loaded(toolView({ revision: '4' })))));
    expect(screen.getByTestId('tool-grant-panel')).toBe(before);
    expect(within(screen.getByTestId('tool-grant-result')).getByText(TOOLS_COPY.saved)).toBeDefined();
  });

  it('renders_the_denied_line', async () => {
    await act(() => {
      render(ui(section({}, loaded({ kind: 'denied' }))));
      return Promise.resolve();
    });
    expect(screen.getByText('You cannot view the tools of this key.')).toBeDefined();
    expect(screen.queryByTestId('tool-grant-panel')).toBeNull();
  });

  it('renders_nothing_for_disabled', async () => {
    await act(() => {
      render(ui(section({}, loaded({ kind: 'disabled' }))));
      return Promise.resolve();
    });
    expect(screen.queryByTestId('tool-grant-panel')).toBeNull();
    expect(screen.queryByTestId('key-tools')).toBeNull();
  });

  it('renders_the_error_line', async () => {
    await act(() => {
      render(ui(section({}, loaded({ kind: 'error', error: PERMISSION_ERROR }))));
      return Promise.resolve();
    });
    expect(screen.queryByTestId('tool-grant-panel')).toBeNull();
    expect(within(screen.getByTestId('key-tools')).getByRole('alert')).toBeDefined();
  });

  it('renders_the_not_listed_line', async () => {
    await act(() => {
      render(ui(section({}, { kind: 'not-listed' })));
      return Promise.resolve();
    });
    expect(screen.getByText('This key is not on this page.')).toBeDefined();
    expect(screen.queryByTestId('tool-grant-panel')).toBeNull();
  });

  it('renders_nothing_for_none', async () => {
    await act(() => {
      render(ui(section({}, { kind: 'none' })));
      return Promise.resolve();
    });
    expect(screen.queryByTestId('tool-grant-panel')).toBeNull();
    expect(screen.queryByTestId('key-tools')).toBeNull();
  });
});

describe('an open TokenPanel', () => {
  it('a_successful_tools_save_leaves_an_open_token_panel', async () => {
    const user = userEvent.setup();
    const pending = deferred();
    const { rerender } = render(
      ui(
        section({}, loaded()),
        actions(() => pending.promise),
      ),
    );
    await act(() => Promise.resolve());
    await openTokenPanel(user);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await act(async () => {
      pending.resolve({ ok: true });
      await pending.promise;
    });
    await within(screen.getByTestId('tool-grant-result')).findByText(TOOLS_COPY.saved);
    await refresh(
      rerender,
      ui(
        section({}, loaded(toolView({ revision: '4' }))),
        actions(() => pending.promise),
      ),
    );
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    expect(within(screen.getByTestId('tool-grant-result')).getByText(TOOLS_COPY.saved)).toBeDefined();
  });

  it('a_failed_tools_save_leaves_an_open_token_panel', async () => {
    const user = userEvent.setup();
    const pending = deferred();
    render(
      ui(
        section({}, loaded()),
        actions(() => pending.promise),
      ),
    );
    await act(() => Promise.resolve());
    await openTokenPanel(user);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await act(async () => {
      pending.resolve({ ok: false, error: PERMISSION_ERROR });
      await pending.promise;
    });
    await waitFor(() => {
      expect(within(screen.getByTestId('tool-grant-result')).getByRole('alert')).toBeDefined();
    });
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it('a_rejected_tools_action_leaves_an_open_token_panel', async () => {
    const user = userEvent.setup();
    const pending = deferred();
    render(
      ui(
        section({}, loaded()),
        actions(() => pending.promise),
      ),
    );
    await act(() => Promise.resolve());
    await openTokenPanel(user);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await act(async () => {
      pending.reject(new Error('network drop'));
      await pending.promise.catch(() => undefined);
    });
    await within(screen.getByTestId('tool-grant-result')).findByText(TOOLS_COPY.unreached);
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it('a_move_to_another_key_tools_view_leaves_an_open_token_panel', async () => {
    const user = userEvent.setup();
    const { rerender } = render(ui(section({}, { kind: 'none' })));
    await act(() => Promise.resolve());
    await openTokenPanel(user);
    // The page renders again for the click on "Tools": same owner, so the frame stays.
    await refresh(rerender, ui(section({}, loaded())));
    expect(screen.getByTestId('tool-grant-panel')).toBeDefined();
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it('the_result_of_key_a_does_not_show_on_key_b', async () => {
    const user = userEvent.setup();
    const keyBTools: KeyToolsView = { kind: 'loaded', keyId: 'key-b', prefix: 'pgs_unit_bbb', view: toolView({ subject: { kind: 'key', id: 'key-b' } }) };
    const { rerender } = render(ui(section({}, loaded())));
    await act(() => Promise.resolve());
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByText(TOOLS_COPY.saved);
    await refresh(rerender, ui(section({}, keyBTools, [KEY_A, { ...KEY_B, tools: true }])));
    expect(within(screen.getByTestId('tool-grant-panel')).getByRole('heading', { level: 3, name: /^Tools of key/ }).textContent).toBe('Tools of key pgs_unit_bbb');
    expect(screen.queryByText(TOOLS_COPY.saved)).toBeNull();
  });
});

describe('the Tools column', () => {
  it('shows_the_tools_column_only_when_a_row_has_tools', async () => {
    await act(() => {
      render(ui(section({}, { kind: 'none' }, [KEY_B])));
      return Promise.resolve();
    });
    expect(screen.queryByText('Tools', { selector: 'th span' })).toBeNull();
    cleanup();
    await act(() => {
      render(ui(section()));
      return Promise.resolve();
    });
    expect(screen.getByText('Tools', { selector: 'th span' })).toBeDefined();
  });
});
