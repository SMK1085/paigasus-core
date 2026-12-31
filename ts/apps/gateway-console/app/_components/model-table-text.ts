// SPDX-License-Identifier: Apache-2.0
//
// The text of the cells of the Models tab tables. The definition files read it.
import { MODELS_COPY } from '../(console)/models/copy';
import { API_SUPPORT_LABEL, PROVIDER_LABEL, priceText, type ModelRowView, type ProviderName } from '../(console)/models/view';

/** The `cellProps` of a cell with a long value: a value with no space wraps. */
export const wrap = () => ({ className: 'wrap-anywhere' });

export const count = (value: number): string => value.toLocaleString('en-US');

export const plural = (value: number, word: string): string => `${String(value)} ${word}${value === 1 ? '' : 's'}`;

export const providerText = (provider: ProviderName | null): string => (provider === null ? '' : PROVIDER_LABEL[provider]);

/** The group of a provider. A `null` provider is not known, so it does not group as "None". */
export const providerGroupValue = (row: { readonly provider: ProviderName | null }): string => (row.provider === null ? 'Not known' : PROVIDER_LABEL[row.provider]);

/** The group of a key. The page has no name for a key that it did not read. */
export const keyGroupValue = (row: Pick<ModelRowView, 'keyName'>): string => row.keyName ?? 'Not known';

export const apiText = (apiSupport: ModelRowView['apiSupport']): string => (apiSupport === null ? '' : API_SUPPORT_LABEL[apiSupport]);

/**
 * The group of an API. An empty cell means "None" only when the page knows that the model has no API,
 * as for an Anthropic model. It does not know this for a value that this build does not know, or with
 * no known provider.
 */
export function apiGroupValue(row: Pick<ModelRowView, 'apiSupport' | 'apiSupportUnknown' | 'provider'>): string {
  const notKnown = row.apiSupport === null && (row.apiSupportUnknown === true || row.provider === null || row.provider === 'unknown');
  return notKnown ? 'Not known' : apiText(row.apiSupport);
}

/** The group of an owner. The layer writes "None" for an empty group value, and "Owner: None" reads as a fact. */
export const ownerGroupValue = (row: { readonly ownerLabel: string }): string => (row.ownerLabel === '' ? 'Not known' : row.ownerLabel);

export const statusText = (active: boolean): string => (active ? MODELS_COPY.active : MODELS_COPY.disabled);

export function priceLine(prices: ModelRowView['prices']): string {
  const main = `${priceText(prices.input)} in · ${priceText(prices.output)} out`;
  const cacheRead = prices.cacheRead === null ? '' : ` · ${priceText(prices.cacheRead)} cache read`;
  const cacheWrite = prices.cacheWrite === null ? '' : ` · ${priceText(prices.cacheWrite)} cache write`;
  return `${main}${cacheRead}${cacheWrite} per 1M tokens`;
}
