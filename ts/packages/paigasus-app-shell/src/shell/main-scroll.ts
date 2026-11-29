// SPDX-License-Identifier: Apache-2.0
import { useEffect, useLayoutEffect, useRef, type RefObject } from 'react';
import { usePathname } from 'next/navigation';
import { isAtOrUnder } from '../zone/resolve';

const SCROLL_KEYS: ReadonlySet<string> = new Set(['PageUp', 'PageDown', ' ', 'ArrowUp', 'ArrowDown', 'Home', 'End']);

type Offset = { readonly top: number; readonly left: number };

function hashId(hash: string): string {
  const raw = hash.slice(1);
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw; // A malformed escape such as `%E0` must not throw inside a layout effect.
  }
}

// Next 16.4.6 (layout-router) looks up the id first and the name second.
function hashNamesElement(id: string): boolean {
  return document.getElementById(id) !== null || document.getElementsByName(id).length > 0;
}

/**
 * Gives `main`, the scroll container of the shell, its navigation behaviour (SMA-862).
 * A pathname change resets the offset, unless the hash names an element. Back and Forward restore
 * the stored offset for each pathname plus query string. The key is the pathname from `usePathname()`
 * plus `window.location.search`. The scroll listener reads the search at scroll time. A change of
 * the query alone does not run the layout effect, so Next.js handles its scroll. Back between two
 * queries of one pathname does not restore the offset. The stored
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
      if (shown.current !== null) offsets.current.set(shown.current + window.location.search, { top: element.scrollTop, left: element.scrollLeft });
    };
    const onPopState = (): void => {
      // `usePathname()` has the base path removed; `window.location` keeps it.
      const path = window.location.pathname;
      const stripped = basePath !== '' && isAtOrUnder(path, basePath) ? path.slice(basePath.length) : path;
      traversalTo.current = stripped === '' ? '/' : stripped;
    };
    // A full page load leaves focus on `body`, and a scroll key then scrolls nothing, because the
    // window does not scroll. Focus `main` and let the default action of the key scroll it. Tab and
    // every other key do nothing here, so Tab still starts at the skip link.
    const onKeyDown = (event: KeyboardEvent): void => {
      const active = document.activeElement;
      if (active !== null && active !== document.body) return;
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      if (!SCROLL_KEYS.has(event.key)) return;
      element.focus({ preventScroll: true });
    };
    element.addEventListener('scroll', onScroll);
    window.addEventListener('popstate', onPopState);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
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
      const stored = offsets.current.get(pathname + window.location.search);
      element.scrollTop = stored?.top ?? 0;
      element.scrollLeft = stored?.left ?? 0;
    } else {
      if (hash === '' || !hashNamesElement(hashId(hash))) {
        element.scrollTop = 0;
        element.scrollLeft = 0;
      }
      // A reset from 0 to 0 fires no scroll event, so record the shown offset now. Otherwise Back
      // restores an older offset of this URL instead of the last one the user saw.
      offsets.current.set(pathname + window.location.search, { top: element.scrollTop, left: element.scrollLeft });
    }
    traversalTo.current = null;
    const active = document.activeElement;
    if (active === null || active === document.body) element.focus({ preventScroll: true });
  }, [pathname, main]);
}
