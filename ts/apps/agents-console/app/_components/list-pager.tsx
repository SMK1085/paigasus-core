// SPDX-License-Identifier: Apache-2.0
//
// The pager of a list in a SectionCard. A function, not a component: with nothing to link it returns
// `undefined`, so the card renders no empty footer.
import type { ReactElement } from 'react';
import { Pager } from '@paigasus/ui';

export function listPager({ label, firstHref, nextHref }: { readonly label: string; readonly firstHref: string | null; readonly nextHref: string | null }): ReactElement | undefined {
  if (firstHref === null && nextHref === null) return undefined;
  return <Pager label={label} previousHref={firstHref} previousLabel="First page" nextHref={nextHref} prefetch={false} />;
}
