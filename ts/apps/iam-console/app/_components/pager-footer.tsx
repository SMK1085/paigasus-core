// SPDX-License-Identifier: Apache-2.0
//
// The pager as the footer of a SectionCard (SMA-1097).
import type { ReactElement } from 'react';
import { Pager, type PagerProps } from '@paigasus/ui';

/** undefined when there is no link, so the card has no empty footer. */
export function pagerFooter(props: PagerProps): ReactElement | undefined {
  return props.previousHref === null && props.nextHref === null ? undefined : <Pager {...props} />;
}
