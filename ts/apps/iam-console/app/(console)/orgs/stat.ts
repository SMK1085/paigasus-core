// SPDX-License-Identifier: Apache-2.0
//
// The data of the stat cards on a node overview (SMA-1097). A count that fails gives a note, not a number.
import type { PaigasusError } from '@paigasus/sdk/errors/types';

export type Stat = { readonly value: string | null; readonly note: 'No access' | 'Not available' | null };

/** null: the tab is not shown, so the card is not rendered. */
export type NodeStatsData = { readonly members: Stat | null; readonly childList: Stat | null };

export const NO_ACCESS: Stat = { value: null, note: 'No access' };

export function countStat(value: string): Stat {
  return { value, note: null };
}

export function failedStat(error: PaigasusError): Stat {
  return error.presentation === 'forbidden' ? NO_ACCESS : { value: null, note: 'Not available' };
}
