// SPDX-License-Identifier: Apache-2.0
'use client';

import type { SortingState } from '@tanstack/react-table';
import { useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { Pager } from '../components/pager';
import { Table } from '../components/table';
import { Body } from './body';
import { readDefinition, type ResolvedDefinition } from './define';
import { NoMatch, NoRows } from './empty';
import { useLayerTable, type LayerRow } from './features';
import { Header } from './header';
import { Pagination } from './pagination';
import { Toolbar } from './toolbar';
import type { DataTableMode, DataTableProps } from './types';
import { clampPage, rowMatchesFilter } from './view';

const DEFAULT_PAGE_SIZE = 50;

/** True when `rows` is the full list. Only then a sort or a filter in the browser gives a correct result. */
function hasFullList(mode: DataTableMode): mode is DataTableMode & { readonly kind: 'complete' } {
  return mode.kind === 'complete' && !mode.truncated;
}

/**
 * The number of rows of a browser page, or `null` when the table shows all its rows. This is the one
 * condition for the pages: the cut of the rows and the page controls both read it. A partial list has
 * pages too, because a page does not change the order or the set of the rows.
 */
function browserPageSize(mode: DataTableMode): number | null {
  return mode.kind === 'complete' ? (mode.pageSize ?? DEFAULT_PAGE_SIZE) : null;
}

/**
 * The one place that changes `mode` into options of the library. A `manual*` option tells the library
 * that the rows already have this step, so the library does not change them.
 */
function modeOptions(mode: DataTableMode, pageSize: number | null) {
  const partial = !hasFullList(mode);
  return {
    manualFiltering: partial,
    manualSorting: partial,
    manualGrouping: partial,
    manualPagination: pageSize === null,
    // The library would also go to page 1 for new rows. The layer sets the page itself.
    autoResetPageIndex: false,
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
  const visibility = columnVisibility(definition, context);
  // At most one column sorts the table.
  const [sorting, setSorting] = useState<SortingState>([]);
  const [filter, setFilter] = useState('');
  const [pageIndex, setPageIndex] = useState(0);
  const pageSize = browserPageSize(mode);
  // A hidden column cannot sort the table, so the table drops that sort.
  if (sorting.some(({ id }) => visibility[id] === false)) {
    setSorting([]);
    setPageIndex(0);
  }
  const table = useLayerTable({
    ...modeOptions(mode, pageSize),
    columns,
    data,
    getRowId: definition.rowId,
    meta: { context },
    globalFilterFn: rowMatchesFilter,
    state: { columnVisibility: visibility, sorting, globalFilter: filter, pagination: { pageIndex, pageSize: pageSize ?? DEFAULT_PAGE_SIZE } },
  });
  const visibleColumns = table.getVisibleLeafColumns();
  const controls = hasFullList(mode) ? mode : null;
  const onSort = (columnId: string): void => {
    setSorting(([current]) => [{ id: columnId, desc: current?.id === columnId && !current.desc }]);
    setPageIndex(0);
  };
  const onFilterChange = (value: string): void => {
    setFilter(value);
    setPageIndex(0);
  };
  const matchCount = table.getFilteredRowModel().rows.length;
  const pageCount = pageSize === null ? 1 : Math.ceil(matchCount / pageSize);
  // The rows can become fewer. The table then shows the last page that exists.
  if (pageSize !== null) {
    const existing = clampPage(pageIndex, matchCount, pageSize);
    if (existing !== pageIndex) setPageIndex(existing);
  }
  const pagesName = label === undefined ? { 'aria-labelledby': labelledBy } : { 'aria-label': `${label} pages` };
  const serverPager = mode.kind === 'server' && mode.pager !== null ? <Pager {...mode.pager} /> : null;
  const footer = pageCount > 1 ? <Pagination name={pagesName} pageIndex={pageIndex} pageCount={pageCount} onPageChange={setPageIndex} /> : serverPager;
  // A caption is the name of the table. An aria attribute would replace it.
  const name = caption === undefined ? { 'aria-label': label, 'aria-labelledby': labelledBy } : {};

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <Toolbar
        page={toolbar}
        filter={
          controls !== null && definition.columns.some((column) => column.meta?.options.filter === true)
            ? { label: controls.filterLabel ?? 'Filter', value: filter, onValueChange: onFilterChange, shown: matchCount, total: rows.length }
            : null
        }
      />
      {rows.length === 0 ? (
        <NoRows mode={mode} empty={empty} />
      ) : matchCount === 0 ? (
        <NoMatch empty={empty} />
      ) : (
        <Table data-testid={testId} {...name}>
          {caption === undefined ? null : <caption className="text-muted-foreground mb-2 caption-top text-left text-sm">{caption}</caption>}
          <Header columns={visibleColumns} sort={controls === null ? null : { current: sorting[0], onSort }} />
          <Body definition={definition} context={context} rows={table.getRowModel().rows} columnCount={visibleColumns.length} />
        </Table>
      )}
      {/* The pager is null with no href. The empty footer must then take no space. */}
      {footer === null ? null : <div className="empty:hidden">{footer}</div>}
    </div>
  );
}
