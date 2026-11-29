// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { StrictMode, type ReactElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { NavEntry } from '../../src/nav/primary-nav';
import { AppShell } from '../../src/shell/app-shell';
import { setPathname } from '../support/next-navigation-double';
import { inShell } from '../support/providers';

vi.mock('next/link', () => import('../support/next-link-double'));
vi.mock('next/navigation', () => import('../support/next-navigation-double'));

const BRAND = { label: 'IAM', href: '/iam' };
const NAV: readonly NavEntry[] = [{ zone: 'iam', href: '/iam/users', label: 'Users', state: { state: 'available' } }];

function Shell(): ReactElement {
  return (
    <AppShell brand={BRAND} nav={NAV}>
      <p id="x">page content</p>
    </AppShell>
  );
}

function pathOf(url: string): string {
  return url.split(/[?#]/)[0] ?? url;
}

function setup(path = '/a'): { main: HTMLElement; go: (next: string, opts?: { traversal?: boolean }) => void } {
  history.pushState(null, '', path);
  setPathname(pathOf(path));
  const view = render(inShell(<Shell />));
  const main = screen.getByRole('main');
  return {
    main,
    go(next, opts) {
      history.pushState(null, '', next);
      if (opts?.traversal === true) window.dispatchEvent(new PopStateEvent('popstate'));
      setPathname(pathOf(next));
      view.rerender(inShell(<Shell />));
    },
  };
}

// jsdom fires no scroll event when scrollTop is set, so the test fires it.
function scrollTo(main: HTMLElement, top: number, left = 0): void {
  main.scrollTop = top;
  main.scrollLeft = left;
  main.dispatchEvent(new Event('scroll'));
}

beforeEach(() => {
  (document.activeElement as HTMLElement | null)?.blur();
});

afterEach(() => {
  history.pushState(null, '', '/');
  vi.restoreAllMocks();
});

describe('useMainScroll (SMA-862)', () => {
  it('resets main on a pathname change', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500, 40);
    go('/b');
    expect(main.scrollTop).toBe(0);
    expect(main.scrollLeft).toBe(0);
  });

  it('does not reset on the first render or on a re-render with the same pathname', () => {
    history.pushState(null, '', '/a');
    setPathname('/a');
    const view = render(inShell(<Shell />));
    const main = screen.getByRole('main');
    main.scrollTop = 500;
    view.rerender(inShell(<Shell />));
    expect(main.scrollTop).toBe(500);
  });

  it('keeps the offset when the hash names an element', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b#x');
    expect(main.scrollTop).toBe(500);
  });

  it('keeps the offset when the hash names an element by its name attribute', () => {
    const { main, go } = setup('/a');
    const anchor = document.createElement('a');
    anchor.name = 'y';
    document.body.append(anchor);
    scrollTo(main, 500);
    go('/b#y');
    expect(main.scrollTop).toBe(500);
    anchor.remove();
  });

  it('resets when the hash names no element', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b#nothing');
    expect(main.scrollTop).toBe(0);
  });

  it('restores the stored offset on back', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b');
    expect(main.scrollTop).toBe(0);
    go('/a', { traversal: true });
    expect(main.scrollTop).toBe(500);
  });

  it('resets on a normal navigation back to a stored URL', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b');
    go('/a');
    expect(main.scrollTop).toBe(0);
  });

  it('a stale traversal mark does not leak', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    history.pushState(null, '', '/a#h');
    window.dispatchEvent(new PopStateEvent('popstate'));
    go('/b');
    expect(main.scrollTop).toBe(0);
  });

  it('restore wins over a clamp event', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b');
    scrollTo(main, 120);
    go('/a', { traversal: true });
    expect(main.scrollTop).toBe(500);
  });

  it('moves focus to main when focus is on body', () => {
    const { main, go } = setup('/a');
    document.body.focus();
    go('/b');
    expect(main).toHaveFocus();
  });

  it('does not move focus from a sidebar link', () => {
    const { main, go } = setup('/a');
    const link = screen.getByRole('link', { name: 'Users' });
    link.focus();
    go('/b');
    expect(link).toHaveFocus();
    expect(main).not.toHaveFocus();
  });

  it('a traversal mark is cleared after use: a later normal navigation to a stored URL resets', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    go('/b');
    go('/a', { traversal: true });
    expect(main.scrollTop).toBe(500);
    go('/b');
    go('/a');
    expect(main.scrollTop).toBe(0);
  });

  it('does not reset or move focus on the initial load under StrictMode', () => {
    history.pushState(null, '', '/a');
    setPathname('/a');
    document.body.focus();
    const view = render(<StrictMode>{inShell(<Shell />)}</StrictMode>);
    const main = screen.getByRole('main');
    expect(main).not.toHaveFocus();
    main.scrollTop = 500;
    view.rerender(<StrictMode>{inShell(<Shell />)}</StrictMode>);
    expect(main.scrollTop).toBe(500);
    expect(main).not.toHaveFocus();
  });

  describe('keyboard scroll with no focused element', () => {
    const press = (key: string, init: KeyboardEventInit = {}): void => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...init }));
    };

    it('focuses main on a scroll key', () => {
      const { main } = setup('/a');
      press('PageDown');
      expect(main).toHaveFocus();
    });

    it('does not focus main on Tab', () => {
      const { main } = setup('/a');
      press('Tab');
      expect(main).not.toHaveFocus();
    });

    it('does not move focus off a focused link', () => {
      const { main } = setup('/a');
      const link = screen.getByRole('link', { name: 'Users' });
      link.focus();
      press('PageDown');
      expect(link).toHaveFocus();
      expect(main).not.toHaveFocus();
    });

    it('ignores a key with ctrl', () => {
      const { main } = setup('/a');
      press('ArrowDown', { ctrlKey: true });
      expect(main).not.toHaveFocus();
    });
  });

  it('does not throw on a malformed hash and resets', () => {
    const { main, go } = setup('/a');
    scrollTo(main, 500);
    expect(() => go('/b#%E0')).not.toThrow();
    expect(main.scrollTop).toBe(0);
  });

  it('stores the offset under the shown page, not the stale location', () => {
    history.pushState(null, '', '/a');
    setPathname('/a');
    const view = render(inShell(<Shell />));
    const main = screen.getByRole('main');
    scrollTo(main, 900);
    // The reset fires a scroll event while `window.location` still shows /a. The store must write
    // under the shown pathname. Only the search comes from `window.location`.
    setPathname('/b');
    view.rerender(inShell(<Shell />));
    scrollTo(main, 0);
    history.pushState(null, '', '/b');
    history.pushState(null, '', '/a');
    window.dispatchEvent(new PopStateEvent('popstate'));
    setPathname('/a');
    view.rerender(inShell(<Shell />));
    expect(main.scrollTop).toBe(900);
  });

  it('restores the offset of the query on back', () => {
    const { main, go } = setup('/a?page=1');
    scrollTo(main, 300);
    go('/b');
    go('/a?page=2');
    scrollTo(main, 700);
    go('/b');
    go('/a?page=1', { traversal: true });
    expect(main.scrollTop).toBe(300);
  });

  it('a reset with no scroll event replaces an older stored offset', () => {
    const { main, go } = setup('/a');
    go('/b');
    scrollTo(main, 700);
    go('/a');
    go('/b'); // main is already at 0, so the reset fires no scroll event.
    go('/a');
    go('/b', { traversal: true });
    expect(main.scrollTop).toBe(0);
  });

  it('restores 0 on a traversal to a query with no stored offset', () => {
    const { main, go } = setup('/a?page=1');
    scrollTo(main, 300);
    go('/b');
    go('/a?page=9', { traversal: true });
    expect(main.scrollTop).toBe(0);
  });

  it('restores on back when the location carries the base path and the hook pathname does not', () => {
    history.pushState(null, '', '/iam/a');
    setPathname('/a');
    const view = render(inShell(<Shell />));
    const main = screen.getByRole('main');
    scrollTo(main, 500);
    history.pushState(null, '', '/iam/b');
    setPathname('/b');
    view.rerender(inShell(<Shell />));
    expect(main.scrollTop).toBe(0);
    history.pushState(null, '', '/iam/a');
    window.dispatchEvent(new PopStateEvent('popstate'));
    setPathname('/a');
    view.rerender(inShell(<Shell />));
    expect(main.scrollTop).toBe(500);
  });

  it('restores on back to the root of the zone (location /iam, hook pathname /)', () => {
    history.pushState(null, '', '/iam');
    setPathname('/');
    const view = render(inShell(<Shell />));
    const main = screen.getByRole('main');
    scrollTo(main, 500);
    history.pushState(null, '', '/iam/b');
    setPathname('/b');
    view.rerender(inShell(<Shell />));
    history.pushState(null, '', '/iam');
    window.dispatchEvent(new PopStateEvent('popstate'));
    setPathname('/');
    view.rerender(inShell(<Shell />));
    expect(main.scrollTop).toBe(500);
  });
});
