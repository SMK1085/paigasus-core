// SPDX-License-Identifier: Apache-2.0
//
// A bounded read of one IAM list. This is a COPY of `ts/apps/iam-console/lib/bounded-read.ts` (SMA-931),
// which is a copy of the gateway console. A later change can move the three to `@paigasus/console-core`.
import 'server-only';
import type { IamResult } from '@paigasus/console-core';

/** The page maximum of IAM. */
export const LIST_PAGE_SIZE = 200;
/** At most five pages per list. */
export const LIST_MAX_PAGES = 5;
/** Each list stops at 1000 rows. */
export const LIST_ROW_CAP = LIST_PAGE_SIZE * LIST_MAX_PAGES;

type Bounded<T> = { readonly rows: readonly T[]; readonly truncated: boolean };

/** Pages of LIST_PAGE_SIZE until a short page, at most LIST_MAX_PAGES. After five full pages, one probe for row 1001. */
export async function readBounded<T>(read: (limit: number, offset: bigint) => Promise<IamResult<readonly T[]>>): Promise<IamResult<Bounded<T>>> {
  const rows: T[] = [];
  for (let page = 0; page < LIST_MAX_PAGES; page += 1) {
    const got = await read(LIST_PAGE_SIZE, BigInt(page * LIST_PAGE_SIZE));
    if (!got.ok) return got;
    rows.push(...got.value);
    if (got.value.length < LIST_PAGE_SIZE) return { ok: true, value: { rows, truncated: false } };
  }
  const probe = await read(1, BigInt(LIST_ROW_CAP));
  if (!probe.ok) return probe;
  return { ok: true, value: { rows, truncated: probe.value.length > 0 } };
}
