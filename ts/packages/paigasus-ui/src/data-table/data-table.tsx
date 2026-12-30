// SPDX-License-Identifier: Apache-2.0
'use client';

import { useEffect, useMemo, useRef, type ReactElement } from 'react';
import { Pager } from '../components/pager';
import { Table } from '../components/table';
import { Body } from './body';
import { readDefinition, type ResolvedDefinition } from './define';
import { NoRows } from './empty';
import { useLayerTable, type LayerRow } from './features';
import { Header } from './header';
import type { DataTableMode, DataTableProps } from './types';

/**
 * The one place that changes `mode` into options of the library. A `manual*` option tells the library
 * that the rows already have this step, so the library does not change them.
 */
function modeOptions(mode: DataTableMode) {
  const onePage = mode.kind === 'server';
  return {
    manualFiltering: onePage,
    manualSorting: onePage,
    manualGrouping: onePage,
    // Complete mode has no page controls yet, so the library must not cut the rows there either.
    manualPagination: true,
  };
}

function columnVisibility(definition: ResolvedDefinition, context: unknown): Record<string, boolean> {
  const { columns, columnVisible } = definition;
  if (columnVisible === undefined) return {};
  return Object.fromEntries(columns.flatMap(({ id }) => (id === undefined ? [] : [[id, columnVisible(id, context)]])));
}

/** Logs each id that two rows have, one time for the life of the table. It logs nothing in production. */
function useRepeatedIdError(rows: readonly LayerRow[], rowId: ResolvedDefinition['rowId']): void {
  const loggedRef = useRef(new Set<string>());
  useEffect(() => {
    if (process.env.NODE_ENV === 'production') return;
    const seen = new Set<string>();
    for (const row of rows) {
      const id = rowId(row);
      if (seen.has(id) && !loggedRef.current.has(id)) {
        loggedRef.current.add(id);
        console.error(`DataTable: two or more rows have the id "${id}". The rowId of a definition must be unique.`);
      }
      seen.add(id);
    }
  }, [rows, rowId]);
}

/**
 * The table of a console page. `table` is the definition that `defineDataTable` made. `mode` tells if
 * `rows` is the list or one page of it.
 */
export function DataTable<Row, Context>(props: DataTableProps<Row, Context>): ReactElement {
  const { table: opaque, rows, mode, label, labelledBy, caption, empty, toolbar, 'data-testid': testId } = props;
  const context: unknown = props.context;
  const definition = readDefinition(opaque);
  const data = rows as unknown as readonly LayerRow[];
  useRepeatedIdError(data, definition.rowId);
  // The library keeps its columns while this array is the same object.
  const columns = useMemo(() => [...definition.columns], [definition]);
  const table = useLayerTable({
    ...modeOptions(mode),
    columns,
    data,
    getRowId: definition.rowId,
    meta: { context },
    state: { columnVisibility: columnVisibility(definition, context) },
  });
  const visibleColumns = table.getVisibleLeafColumns();
  // A caption is the name of the table. An aria attribute would replace it.
  const name = caption === undefined ? { 'aria-label': label, 'aria-labelledby': labelledBy } : {};

  return (
    <div className="flex min-w-0 flex-col gap-3">
      {toolbar}
      {rows.length === 0 ? (
        <NoRows mode={mode} empty={empty} />
      ) : (
        <Table data-testid={testId} {...name}>
          {caption === undefined ? null : <caption className="text-muted-foreground mb-2 caption-top text-left text-sm">{caption}</caption>}
          <Header columns={visibleColumns} />
          <Body definition={definition} context={context} rows={table.getRowModel().rows} columnCount={visibleColumns.length} />
        </Table>
      )}
      {mode.kind === 'server' && mode.pager !== null ? (
        // The pager is null with no href. The empty footer must then take no space.
        <div className="empty:hidden">
          <Pager {...mode.pager} />
        </div>
      ) : null}
    </div>
  );
}
