// SPDX-License-Identifier: Apache-2.0
//
// A time of a view as a page shows it. A time that the host did not give shows as empty text.
import type { ReactElement } from 'react';
import { DateTime } from '@paigasus/ui';
import type { TimeView } from '../../lib/operator-view';

export function Time({ value }: { readonly value: TimeView }): ReactElement {
  return <DateTime value={value} fallback={null} />;
}
