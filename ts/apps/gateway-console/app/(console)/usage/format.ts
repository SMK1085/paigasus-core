// SPDX-License-Identifier: Apache-2.0
//
// The texts of the usage numbers, always en-US (SMA-1149). A missing price is never $0.
import type { TotalsView } from './view';

const COUNT = new Intl.NumberFormat('en-US');
const USD = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' });

export function formatCount(value: number): string {
  return COUNT.format(value);
}

/** null for no value. A cost above zero and below one cent is "< $0.01". */
export function formatUsd(value: string | null): string | null {
  if (value === null || value.trim() === '') return null;
  const amount = Number(value);
  if (!Number.isFinite(amount) || amount < 0) return null;
  return amount > 0 && amount < 0.01 ? '< $0.01' : USD.format(amount);
}

/** The cost divided by the number of requests that have a price. */
export function averageUsd(totals: TotalsView): string | null {
  if (totals.costUsd === null || totals.priced === 0) return null;
  return formatUsd(String(Number(totals.costUsd) / totals.priced));
}

/**
 * The part of the spend that comes from estimated requests. With no estimated request it is $0 when
 * there is a spend. It has no value when there is no spend, or when the estimated requests have no
 * price.
 */
export function estimateSpendUsd(totals: TotalsView): string | null {
  if (totals.estimatedCostUsd !== null) return formatUsd(totals.estimatedCostUsd);
  return totals.estimated === 0 && totals.costUsd !== null ? formatUsd('0') : null;
}

/**
 * Whether a part of the spend comes from estimated requests, so that a value gets "est.". The card
 * "Spend from estimates" shows that part. A request with an estimate and no price is not in the spend.
 */
export function hasEstimatedSpend(totals: TotalsView): boolean {
  return totals.estimatedCostUsd !== null && Number(totals.estimatedCostUsd) > 0;
}

export function estimatedNote(totals: TotalsView): string | null {
  if (totals.estimated === 0 || totals.requests === 0) return null;
  const percent = Math.round((totals.estimated / totals.requests) * 100);
  return percent === 0 ? 'Less than 1% of the requests are estimated' : `${String(percent)}% of the requests are estimated`;
}

export function noPriceNote(totals: TotalsView): string | null {
  if (totals.noPrice === 0) return null;
  if (totals.priced === 0) return 'No price';
  return totals.noPrice === 1 ? '1 request has no price' : `${formatCount(totals.noPrice)} requests have no price`;
}

/** A cell: the spend, 'No price', or '–' when nothing was used. */
export function spendText(totals: TotalsView): string {
  return formatUsd(totals.costUsd) ?? (totals.noPrice > 0 ? 'No price' : '–');
}
