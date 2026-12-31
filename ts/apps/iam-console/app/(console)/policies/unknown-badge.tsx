// SPDX-License-Identifier: Apache-2.0
//
// The badge of a system policy that this console does not know (SMA-1119). No directive: the table and
// the server page use it.
import type { ReactElement } from 'react';
import { Badge } from '@paigasus/ui';

export function UnknownBadge(): ReactElement {
  return <Badge tone="warning">Not known to this console</Badge>;
}
