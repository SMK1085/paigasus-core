// SPDX-License-Identifier: Apache-2.0
//
// The text of the cells of the Models tab tables. The definition files read it.
import { MODELS_COPY } from '../(console)/models/copy';
import { PROVIDER_LABEL, priceText, type ModelRowView, type ProviderName } from '../(console)/models/view';

/** The `cellProps` of a cell with a long value: a value with no space wraps. */
export const wrap = () => ({ className: 'wrap-anywhere' });

export const count = (value: number): string => value.toLocaleString('en-US');

export const plural = (value: number, word: string): string => `${String(value)} ${word}${value === 1 ? '' : 's'}`;

export const providerText = (provider: ProviderName | null): string => (provider === null ? '' : PROVIDER_LABEL[provider]);

/** The group of an owner. The layer writes "None" for an empty group value, and "Owner: None" reads as a fact. */
export const ownerGroupValue = (row: { readonly ownerLabel: string }): string => (row.ownerLabel === '' ? 'Not known' : row.ownerLabel);

export const statusText = (active: boolean): string => (active ? MODELS_COPY.active : MODELS_COPY.disabled);

export function priceLine(prices: ModelRowView['prices']): string {
  const main = `${priceText(prices.input)} in · ${priceText(prices.output)} out`;
  const cacheRead = prices.cacheRead === null ? '' : ` · ${priceText(prices.cacheRead)} cache read`;
  const cacheWrite = prices.cacheWrite === null ? '' : ` · ${priceText(prices.cacheWrite)} cache write`;
  return `${main}${cacheRead}${cacheWrite} per 1M tokens`;
}
