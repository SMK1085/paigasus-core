// SPDX-License-Identifier: Apache-2.0
//
// The shared Tools page of a team or a project (SMA-917). The page's own accessors are mocked at the
// lib/console boundary, and the test reads the element tree that the function returns. It proves the
// branch of each view kind, and that the panel `key` is the stable subject, never the revision.
import { createElement, isValidElement, type ReactElement, type ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ToolGrantOk, ToolGrantView } from '@paigasus/console-core';

vi.mock('server-only', () => ({}));
vi.mock('../../lib/console', () => ({
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: vi.fn(),
  iamClients: vi.fn(),
  iamClientsForAction: vi.fn(),
  mayI: vi.fn(),
}));

const { ToolsPage } = await import('../../app/(console)/orgs/_tools/tools-page');
const { ToolGrantPanel } = await import('../../app/(console)/orgs/_tools/tool-grant-panel');
const { TOOLS_COPY } = await import('@paigasus/app-shell');
const { SectionError } = await import('../../app/_components/section-error');

const TEAM_PRN = 'prn:pgs:iam:::team/0190a100-0000-7000-8000-00000000000a/0190a1b2-0000-7000-8000-0000000000a1';

function ok(revision: string): ToolGrantOk {
  return {
    kind: 'ok',
    subject: { kind: 'node', prn: TEAM_PRN },
    restricted: true,
    revision,
    names: [],
    parentEffective: [],
    setBy: null,
    setByLabel: null,
    setAtLevel: null,
    updatedAt: null,
    canManage: true,
    enforcement: 'enforced',
  };
}

const ERROR: PaigasusError = {
  presentation: 'generic',
  domain: null,
  reason: null,
  rawReason: null,
  rawDomain: null,
  message: 'boom',
  correlationId: 'corr-tools',
  requestId: null,
  retryable: null,
  metadata: {},
  transport: { kind: 'transport', cause: 'network' },
};

function* walk(node: ReactNode): Generator<ReactElement> {
  if (Array.isArray(node)) {
    for (const child of node as ReactNode[]) yield* walk(child);
    return;
  }
  if (!isValidElement(node)) return;
  yield node;
  yield* walk((node.props as { children?: ReactNode }).children);
}

const HEADER = null as unknown as ReactElement;
const TABS = null as unknown as ReactElement;

function page(view: ToolGrantView): ReactElement {
  return ToolsPage({ view, noun: 'team', name: 'Platform', breadcrumbs: [{ label: 'Tools' }], header: HEADER, tabs: TABS });
}
const text = (tree: ReactNode): string =>
  [...walk(tree)].flatMap((element) => (typeof (element.props as { children?: unknown }).children === 'string' ? [(element.props as { children: string }).children] : [])).join('|');

describe('ToolsPage', () => {
  it('gives_the_header_and_the_tabs_to_the_frame', () => {
    const header = createElement('header');
    const tabs = createElement('nav');

    const root = ToolsPage({ view: ok('1'), noun: 'team', name: 'Platform', breadcrumbs: [{ label: 'Tools' }], header, tabs });

    const props = root.props as { header?: ReactElement; tabs?: ReactElement; children?: ReactNode };
    expect(props.header).toBe(header);
    expect(props.tabs).toBe(tabs);
    const inChildren = [...walk(props.children)];
    expect(inChildren).not.toContain(header);
    expect(inChildren).not.toContain(tabs);
  });

  it('an_ok_view_renders_the_panel_keyed_by_the_subject', () => {
    const tree = page(ok('1'));

    const panels = [...walk(tree)].filter((element) => element.type === ToolGrantPanel);
    expect(panels).toHaveLength(1);
    expect(panels[0]?.key).toBe(TEAM_PRN);
    expect(panels[0]?.props).toMatchObject({ noun: 'team', subjectName: 'Platform' });
  });

  it('the_panel_key_does_not_change_with_the_revision', () => {
    const keyOf = (revision: string) => [...walk(page(ok(revision)))].find((element) => element.type === ToolGrantPanel)?.key;

    expect(keyOf('1')).toBe(keyOf('2'));
  });

  it('a_denied_view_renders_the_denied_line_not_a_403', () => {
    const tree = page({ kind: 'denied' });

    expect(text(tree)).toContain(TOOLS_COPY.denied);
    expect([...walk(tree)].some((element) => element.type === ToolGrantPanel)).toBe(false);
  });

  it('a_disabled_view_renders_the_disabled_line', () => {
    expect(text(page({ kind: 'disabled' }))).toContain(TOOLS_COPY.disabled);
  });

  it('an_error_view_renders_a_section_error', () => {
    const tree = page({ kind: 'error', error: ERROR });

    const found = [...walk(tree)].filter((element) => element.type === SectionError);
    expect(found).toHaveLength(1);
    expect(found[0]?.props).toMatchObject({ error: ERROR });
  });
});
