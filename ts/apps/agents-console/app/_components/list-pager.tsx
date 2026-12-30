// SPDX-License-Identifier: Apache-2.0
//
// The pager of a list, for a DataTable and for the footer of a SectionCard. `listPager` is a function, not
// a component: with nothing to link it returns `undefined`, so the card renders no empty footer.
import type { ReactElement } from 'react';
import { Pager, type PagerProps } from '@paigasus/ui';

export type ListLinks = { readonly label: string; readonly firstHref: string | null; readonly nextHref: string | null };

/** The pager of the links, or `null` when there is nothing to link. */
export function tablePager({ label, firstHref, nextHref }: ListLinks): PagerProps | null {
  if (firstHref === null && nextHref === null) return null;
  return { label, previousHref: firstHref, previousLabel: 'First page', nextHref, prefetch: false };
}

export function listPager(links: ListLinks): ReactElement | undefined {
  const pager = tablePager(links);
  return pager === null ? undefined : <Pager {...pager} />;
}
