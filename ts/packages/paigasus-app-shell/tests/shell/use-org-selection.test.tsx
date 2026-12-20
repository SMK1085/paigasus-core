// SPDX-License-Identifier: Apache-2.0
import { renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import type { NavEntry } from '../../src/nav/rows';
import { serializeOrgCookie } from '../../src/shell/org-cookie';
import { useOrgSelection } from '../../src/shell/use-org-selection';
import { setParams } from '../support/next-navigation-double';
import { inZone } from '../support/providers';

vi.mock('next/navigation', () => import('../support/next-navigation-double'));

const A = '0190f5b4-0000-7000-8000-00000000000a';
const B = '0190f5b4-0000-7000-8000-00000000000b';
const OTHER = '0190f5b4-0000-7000-8000-00000000000c';
const IAM: NavEntry = { zone: 'iam', href: '/iam/orgs', label: 'IAM', state: { state: 'available' }, orgsPath: '/iam/orgs' };
const GATEWAY: NavEntry = { zone: 'gateway', href: '/gateway/', label: 'AI Gateway', state: { state: 'available' }, orgsPath: '/gateway/orgs' };

type Input = Parameters<typeof useOrgSelection>[0];

function run(input: Partial<Input> = {}) {
  const { result, rerender } = renderHook(() => useOrgSelection({ orgIds: [A, B], remembered: null, consoles: [IAM, GATEWAY], ...input }), {
    wrapper: ({ children }) => inZone(children),
  });
  return { current: () => result.current.currentId, hrefs: () => result.current.consoles.map((entry) => entry.href), rerender };
}

// A spy, not a read of document.cookie: jsdom on http drops a Secure cookie.
let written: MockInstance<(value: string) => void>;

beforeEach(() => {
  setParams({});
  written = vi.spyOn(document, 'cookie', 'set');
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('useOrgSelection (SMA-975)', () => {
  it('the URL wins over the memory, and is remembered', () => {
    setParams({ org: B });
    const hook = run({ remembered: A });
    expect(hook.current()).toBe(B);
    expect(hook.hrefs()).toEqual(['/iam/orgs', `/gateway/orgs/${B}`]);
    expect(written.mock.calls).toEqual([[serializeOrgCookie(B)]]);
  });

  it('an upper-case organization in the URL becomes lower case in the cookie and the links', () => {
    setParams({ org: B.toUpperCase() });
    const hook = run();
    expect(hook.current()).toBe(B);
    expect(hook.hrefs()).toEqual(['/iam/orgs', `/gateway/orgs/${B}`]);
    expect(written.mock.calls).toEqual([[serializeOrgCookie(B)]]);
  });

  it('a page with no organization uses the memory, and the entry of this console keeps its start page', () => {
    const hook = run({ remembered: A });
    expect(hook.current()).toBe(A);
    expect(hook.hrefs()).toEqual(['/iam/orgs', `/gateway/orgs/${A}`]);
    expect(written).not.toHaveBeenCalled();
  });

  it('no memory: none selected, and the start pages', () => {
    const hook = run();
    expect(hook.current()).toBeNull();
    expect(hook.hrefs()).toEqual(['/iam/orgs', '/gateway/']);
  });

  it('a remembered organization that is not in the list is ignored', () => {
    const hook = run({ remembered: OTHER });
    expect(hook.current()).toBeNull();
    expect(hook.hrefs()).toEqual(['/iam/orgs', '/gateway/']);
    expect(written).not.toHaveBeenCalled();
  });

  it('an organization in the URL that is not in the list: none selected, and the memory does not change', () => {
    setParams({ org: OTHER });
    const hook = run({ remembered: A });
    expect(hook.current()).toBeNull();
    expect(hook.hrefs()).toEqual(['/iam/orgs', '/gateway/']);
    expect(written).not.toHaveBeenCalled();
  });

  it('an empty list (a failed scope read) selects nothing and keeps the cookie', () => {
    setParams({ org: A });
    const hook = run({ orgIds: [], remembered: A });
    expect(hook.current()).toBeNull();
    expect(written).not.toHaveBeenCalled();
  });

  it('keeps the organization after a client navigation, when the layout does not render again on the server', () => {
    setParams({ org: B });
    const hook = run({ remembered: A });
    setParams({});
    hook.rerender();
    expect(hook.current()).toBe(B);
    expect(hook.hrefs()).toEqual(['/iam/orgs', `/gateway/orgs/${B}`]);
  });

  it('an entry with no orgsPath does not change', () => {
    const plain: NavEntry = { zone: 'gateway', href: '/gateway/', label: 'AI Gateway', state: { state: 'available' } };
    expect(run({ remembered: A, consoles: [IAM, plain] }).hrefs()).toEqual(['/iam/orgs', '/gateway/']);
  });
});
