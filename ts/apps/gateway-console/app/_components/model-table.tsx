// SPDX-License-Identifier: Apache-2.0
//
// The table of the models (SMA-1138). One record is the facts of a model and, below them, its price
// and limit line and its controls.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import type { ReactNode } from 'react';
import { MODELS_COPY } from '../(console)/models/copy';
import type { ModelRowView } from '../(console)/models/view';
import { apiGroupValue, apiText, count, keyGroupValue, plural, priceLine, providerGroupValue, providerText, statusText, wrap } from './model-table-text';

export type ModelTableContext = {
  /** The controls of one row. `undefined` for a person who cannot change a model or its grants. */
  readonly controls: ((row: ModelRowView) => ReactNode) | undefined;
};

export const modelTable = defineDataTable<ModelRowView, ModelTableContext>({
  rowId: (row) => row.id,
  recordProps: () => ({ 'data-testid': 'model-row' }),
  detail: (row, { controls }) => (
    <div className="flex flex-col gap-1">
      <p className="text-muted-foreground flex flex-wrap gap-x-3">
        <span>{priceLine(row.prices)}</span>
        <span>{`max output ${count(row.maxOutputTokens)}`}</span>
        <span>{`context ${count(row.contextWindowTokens)}`}</span>
        {row.askStreamUsage ? <span>{MODELS_COPY.asksForUsage}</span> : null}
        {row.grantCount === null ? null : <span>{plural(row.grantCount, 'grant')}</span>}
      </p>
      {controls?.(row)}
    </div>
  ),
  columns: (col) => [
    col.accessor('name', { header: MODELS_COPY.columnName, sort: true, filter: true, rowHeader: true, cellProps: wrap }),
    col.accessor((row) => providerText(row.provider), { id: 'provider', header: MODELS_COPY.columnProvider, sort: true, filter: true, group: true, groupValue: providerGroupValue, cellProps: wrap }),
    col.accessor('vendorModel', { header: MODELS_COPY.columnVendorModel, sort: true, filter: true, cellProps: wrap }),
    col.accessor((row) => apiText(row.apiSupport), { id: 'api', header: MODELS_COPY.columnApi, sort: true, group: true, groupValue: apiGroupValue, cellProps: wrap }),
    col.accessor((row) => row.keyName, { id: 'key', header: MODELS_COPY.columnKey, sort: true, group: true, groupValue: keyGroupValue, cellProps: wrap }),
    col.accessor((row) => row.notUsable ?? statusText(row.active), { id: 'status', header: MODELS_COPY.columnStatus, sort: true, group: true, cellProps: wrap }),
  ],
});
