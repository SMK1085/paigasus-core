// SPDX-License-Identifier: Apache-2.0
import { useEffect, useLayoutEffect, useRef, type RefObject } from 'react';
import { usePathname } from 'next/navigation';

type Offset = { readonly top: number; readonly left: number };

function hashId(hash: string): string {
  const raw = hash.slice(1);
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw; // A malformed escape such as `%E0` must not throw inside a layout effect.
  }
}

/**
 * Gives `main`, the scroll container of the shell, its navigation behaviour (SMA-862).
 * A pathname change resets the offset, unless the hash names an element. Back and Forward restore
 * the stored offset for each pathname. The offset is stored under the pathname that `usePathname()`
 * reports, never under `window.location`: the browser delivers a scroll event at a later frame, and
 * `window.location` does not change at the same time as the page that `main` shows. The stored
 * offset is the last offset of the page, so a scroll to the top just before the click is what Back
 * restores. Focus moves to `main` only when no element has it. The layout effect runs after Next's
 * own scroll handler, so this hook has the last word.
 */
export function useMainScroll(main: RefObject<HTMLElement | null>, basePath: string): void {
  const pathname = usePathname();
  const offsets = useRef(new Map<string, Offset>());
  const traversalTo = useRef<string | null>(null);
  // The pathname of the last layout-effect run. Not a first-render flag: StrictMode runs the mount
  // effect twice, and a flag would let the second run reset `main` on the initial load.
  const previous = useRef<string | null>(null);
  // The pathname of the page that `main` shows. The scroll listener stores offsets under it.
  const shown = useRef<string | null>(null);

  useEffect(() => {
    const element = main.current;
    if (element === null) return;
    const onScroll = (): void => {
      offsets.current.set(shown.current ?? pathname, { top: element.scrollTop, left: element.scrollLeft });
    };
    const onPopState = (): void => {
      // `usePathname()` has the base path removed; `window.location` keeps it.
      const path = window.location.pathname;
      const stripped = basePath !== '' && path.startsWith(basePath) ? path.slice(basePath.length) : path;
      traversalTo.current = stripped === '' ? '/' : stripped;
    };
    element.addEventListener('scroll', onScroll);
    window.addEventListener('popstate', onPopState);
    return () => {
      element.removeEventListener('scroll', onScroll);
      window.removeEventListener('popstate', onPopState);
    };
  }, [main, basePath]);

  useLayoutEffect(() => {
    if (previous.current === pathname) return;
    const isFirst = previous.current === null;
    previous.current = pathname;
    shown.current = pathname;
    if (isFirst) return;
    const element = main.current;
    if (element === null) return;
    const hash = window.location.hash;
    if (traversalTo.current === pathname) {
      const stored = offsets.current.get(pathname);
      element.scrollTop = stored?.top ?? 0;
      element.scrollLeft = stored?.left ?? 0;
    } else if (hash === '' || document.getElementById(hashId(hash)) === null) {
      element.scrollTop = 0;
      element.scrollLeft = 0;
    }
    traversalTo.current = null;
    const active = document.activeElement;
    if (active === null || active === document.body) element.focus({ preventScroll: true });
  }, [pathname, main]);
}
