// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ColumnDef } from '@tanstack/react-table';
import { layerColumnHelper, type LayerFeatures, type LayerRow } from './features';
import { compareRows } from './sort';
import type { ColumnHelper, ColumnOptions, DataTableDefinition, DataTableDefinitionInput } from './types';

type LayerColumn = ColumnDef<LayerFeatures, LayerRow>;
type LayerOptions = ColumnOptions<LayerRow, unknown, unknown>;

/** A definition as the layer reads it: the keys of the input, with the columns of the library. */
export type ResolvedDefinition = Omit<DataTableDefinitionInput<LayerRow, unknown>, 'columns'> & {
  readonly columns: readonly LayerColumn[];
};

const helper = layerColumnHelper<LayerRow>();

/** The part that all columns have. The `meta` keeps our options, and the cell gets the `context` of the table. */
function sharedColumn(id: string, options: LayerOptions) {
  const { cell, header } = options;
  return {
    id,
    header,
    meta: { options },
    ...(cell === undefined
      ? {}
      : {
          cell: (info: { row: { id: string; original: LayerRow }; getValue: () => unknown; table: { options: { meta?: { context: unknown } } } }) =>
            cell({ row: info.row, getValue: info.getValue, context: info.table.options.meta?.context }),
        }),
  };
}

function accessorColumn(source: string | ((row: LayerRow) => unknown), options: LayerOptions): LayerColumn {
  // A function for a key too: the library reads a key with a dot as a path.
  const read = typeof source === 'string' ? (row: LayerRow) => row[source] : source;
  const id = options.id ?? (typeof source === 'string' ? source : undefined);
  if (id === undefined) throw new Error(`The column "${options.header}" has a function accessor, so it needs an id.`);
  const { groupValue } = options;
  return helper.accessor(read, {
    ...sharedColumn(id, options),
    enableSorting: options.sort ?? false,
    sortFn: compareRows,
    // The library then gives `undefined` to `compareRows` too.
    sortUndefined: false,
    enableGlobalFilter: options.filter ?? false,
    enableGrouping: options.group ?? false,
    ...(groupValue === undefined ? {} : { getGroupingValue: groupValue }),
  });
}

const columnHelper = {
  accessor: accessorColumn,
  display: (options: LayerOptions & { readonly id: string }): LayerColumn => helper.display(sharedColumn(options.id, options)),
};

/**
 * Makes the definition of one table. Call it at module scope in a `'use client'` module, and export
 * the result. A server page can then pass it to `DataTable`.
 */
export function defineDataTable<Row, Context = undefined>(input: DataTableDefinitionInput<Row, Context>): DataTableDefinition<Row, Context> {
  const { columns, ...rest } = input;
  const definition = {
    ...rest,
    columns: columns(columnHelper as unknown as ColumnHelper<Row, Context>),
  };
  return definition as DataTableDefinition<Row, Context>;
}

/** Internal. Gives the content of an opaque definition. */
export function readDefinition<Row, Context>(definition: DataTableDefinition<Row, Context>): ResolvedDefinition {
  return definition as unknown as ResolvedDefinition;
}
