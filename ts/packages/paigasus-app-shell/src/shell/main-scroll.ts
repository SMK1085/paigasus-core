// SPDX-License-Identifier: Apache-2.0
import { useEffect, useLayoutEffect, useRef, type RefObject } from 'react';
import { usePathname } from 'next/navigation';

type Offset = { readonly top: number; readonly left: number };

function key(): string {
  return window.location.pathname + window.location.search;
}

/**
 * Gives `main`, the scroll container of the shell, its navigation behaviour (SMA-862).
 * A pathname change resets the offset, unless the hash names an element. Back and Forward restore
 * the stored offset. Focus moves to `main` only when no element has it. The layout effect runs
 * after Next's own scroll handler, so this hook has the last word.
 */
export function useMainScroll(main: RefObject<HTMLElement | null>): void {
  const pathname = usePathname();
  const offsets = useRef(new Map<string, Offset>());
  const traversalTo = useRef<string | null>(null);
  const first = useRef(true);

  useEffect(() => {
    const element = main.current;
    if (element === null) return;
    const onScroll = (): void => {
      offsets.current.set(key(), { top: element.scrollTop, left: element.scrollLeft });
    };
    const onPopState = (): void => {
      traversalTo.current = key();
    };
    element.addEventListener('scroll', onScroll);
    window.addEventListener('popstate', onPopState);
    return () => {
      element.removeEventListener('scroll', onScroll);
      window.removeEventListener('popstate', onPopState);
    };
  }, [main]);

  useLayoutEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    const element = main.current;
    if (element === null) return;
    const hash = window.location.hash;
    if (traversalTo.current === key()) {
      const stored = offsets.current.get(key());
      element.scrollTop = stored?.top ?? 0;
      element.scrollLeft = stored?.left ?? 0;
    } else if (hash === '' || document.getElementById(decodeURIComponent(hash.slice(1))) === null) {
      element.scrollTop = 0;
      element.scrollLeft = 0;
    }
    traversalTo.current = null;
    const active = document.activeElement;
    if (active === null || active === document.body) element.focus({ preventScroll: true });
  }, [pathname, main]);
}
