// SPDX-License-Identifier: Apache-2.0
//
// The rows of the four sections of the Models tab (SMA-1019 spec § 5.2). Each section is its own
// component, so a control can be added to its rows: the key rows take their controls from KeyPanel
// (./key-panel.tsx), and the model rows from ModelPanel (./model-panel.tsx). The others are read
// only. They get plain data only. A section heading, a denial and an error are the block's work (../(console)/models/block.tsx).
//
// Each section is a DataTable that has all its rows, so a column header sorts it and a filter shows for
// a long list (SMA-1107 spec § 8, § 9). A key and a model have their own `<tbody>`. The detail area of
// a model has the price and limit line and the controls. The detail area of a key, if it has one, has
// the base URL and the controls. A sort keeps the state of the controls. The definitions are in the
// *-table.tsx files next to this file (SMA-1138). CLIENT module.
'use client';

import type { ReactElement, ReactNode } from 'react';
import { DataTable } from '@paigasus/ui/data-table';
import { MODELS_COPY, type NodeKindWord } from '../(console)/models/copy';
import type { AvailableRow, GrantedRow, KeyRow, ModelRowView } from '../(console)/models/view';
import { availableModelTable } from './available-model-table';
import { grantedModelTable } from './granted-model-table';
import { modelKeyTable } from './model-key-table';
import { modelTable } from './model-table';

/** The text of an empty section. One sentence with no heading, so not the EmptyState of @paigasus/ui. */
function Empty({ text }: { readonly text: string }): ReactElement {
  return <p className="border-border text-foreground rounded-pgs border border-dashed p-8 text-center text-sm font-medium wrap-anywhere">{text}</p>;
}

export function KeysSection({
  rows,
  showUsedBy,
  controls,
}: {
  readonly rows: readonly KeyRow[];
  readonly showUsedBy: boolean;
  /** The controls of one row. Absent for a person who cannot change a key. */
  readonly controls?: (row: KeyRow) => ReactNode;
}): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noKeys} />;
  return (
    <DataTable
      table={modelKeyTable}
      rows={rows}
      label={MODELS_COPY.keysTitle}
      context={{ showUsedBy, controls }}
      mode={{ kind: 'complete', truncated: false, pageSize: rows.length, filterLabel: MODELS_COPY.filterKeys, groupLabel: MODELS_COPY.groupKeys }}
    />
  );
}

export function ModelsSection({
  rows,
  controls,
}: {
  readonly rows: readonly ModelRowView[];
  /** The controls of one row. Absent for a person who cannot change a model. */
  readonly controls?: (row: ModelRowView) => ReactNode;
}): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noModels} />;
  return (
    <DataTable
      table={modelTable}
      rows={rows}
      label={MODELS_COPY.modelsTitle}
      context={{ controls }}
      mode={{ kind: 'complete', truncated: false, pageSize: rows.length, filterLabel: MODELS_COPY.filterModels, groupLabel: MODELS_COPY.groupModels }}
    />
  );
}

export function GrantedSection({ rows, kind }: { readonly rows: readonly GrantedRow[]; readonly kind: NodeKindWord }): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noGranted(kind)} />;
  return (
    <DataTable
      table={grantedModelTable}
      rows={rows}
      label={MODELS_COPY.grantedTable}
      mode={{ kind: 'complete', truncated: false, pageSize: rows.length, filterLabel: MODELS_COPY.filterGranted, groupLabel: MODELS_COPY.groupGranted }}
    />
  );
}

export function AvailableSection({ rows, kind }: { readonly rows: readonly AvailableRow[]; readonly kind: NodeKindWord }): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noAvailable(kind)} />;
  return (
    <DataTable
      table={availableModelTable}
      rows={rows}
      label={MODELS_COPY.availableTable}
      mode={{ kind: 'complete', truncated: false, pageSize: rows.length, filterLabel: MODELS_COPY.filterAvailable, groupLabel: MODELS_COPY.groupAvailable }}
    />
  );
}
