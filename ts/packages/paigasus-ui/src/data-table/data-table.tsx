// SPDX-License-Identifier: Apache-2.0
'use client';

import type { SortingState } from '@tanstack/react-table';
import { useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { Pager } from '../components/pager';
import { Table } from '../components/table';
import { Body, type BodyGroup, type LayerTableRow } from './body';
import { readDefinition, type ResolvedDefinition } from './define';
import { NoMatch, NoRows } from './empty';
import { useLayerTable, type LayerColumnMeta, type LayerRow } from './features';
import { Header } from './header';
import { Pagination } from './pagination';
import { Toolbar } from './toolbar';
import type { DataTableMode, DataTableProps } from './types';
import { clampPage, groupHeaderText, groupKey, groupsInOrder, groupValueOf, rowMatchesFilter, type FilterValue } from './view';

const DEFAULT_PAGE_SIZE = 50;
/** With fewer rows, a table has no grouping. */
const GROUP_MIN_ROWS = 2;
const NO_CLOSED_GROUPS: ReadonlySet<string> = new Set();

/** True when `rows` is the full list. Only then a sort or a filter in the browser gives a correct result. */
function hasFullList(mode: DataTableMode): mode is DataTableMode & { readonly kind: 'complete' } {
  return mode.kind === 'complete' && !mode.truncated;
}

/**
 * The number of rows of a browser page, or `null` when the table shows all its rows. This is the one
 * condition for the pages: the cut of the rows and the page controls both read it. A partial list has
 * pages too, because a page does not change the order or the set of the rows. A grouped table has none.
 * A page size below 1, or one that is not finite, gives no correct page count. The default replaces it.
 */
function browserPageSize(mode: DataTableMode, grouped: boolean): number | null {
  if (mode.kind !== 'complete' || grouped) return null;
  const { pageSize = DEFAULT_PAGE_SIZE } = mode;
  return Number.isFinite(pageSize) && pageSize >= 1 ? pageSize : DEFAULT_PAGE_SIZE;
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

/** The ids of the columns that the text filter reads now. It does not read a hidden column. */
function filterColumnIdsOf(definition: ResolvedDefinition, visibility: Record<string, boolean>): readonly string[] {
  return definition.columns.flatMap(({ id, meta }) => (id === undefined || meta?.options.filter !== true || visibility[id] === false ? [] : [id]));
}

/**
 * The filter value of the library. An empty input is no filter. The value is a new object when the
 * input or the columns change, and only then. The library compares it to know when to filter again.
 */
function useFilterValue(input: string, columnIds: readonly string[]): FilterValue | '' {
  // The array of ids is new on each render. Its text is not.
  const idsText = JSON.stringify(columnIds);
  return useMemo(() => (input === '' ? '' : { input, columnIds: JSON.parse(idsText) as readonly string[] }), [input, idsText]);
}

type GroupColumn = { readonly id: string; readonly header: string; readonly options: LayerColumnMeta['options'] };

/** The columns that can group the table now. A hidden column cannot. */
function groupColumnsOf(definition: ResolvedDefinition, visibility: Record<string, boolean>): readonly GroupColumn[] {
  return definition.columns.flatMap(({ id, meta }) => {
    const options = meta?.options;
    return id === undefined || options?.group !== true || visibility[id] === false ? [] : [{ id, header: options.header, options }];
  });
}

/** The groups of the filtered and sorted rows. */
function bodyGroups(rows: readonly LayerTableRow[], { id, options }: GroupColumn, closedGroups: ReadonlySet<string>): readonly BodyGroup[] {
  return groupsInOrder(rows, (row) => groupValueOf(row, id, options)).map((group) => {
    const key = groupKey(id, group.value);
    return { key, header: groupHeaderText(options, group.value, group.rows.length), open: !closedGroups.has(key), rows: group.rows };
  });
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
  const filterColumnIds = filterColumnIdsOf(definition, visibility);
  const filterValue = useFilterValue(filter, filterColumnIds);
  const [pageIndex, setPageIndex] = useState(0);
  const [groupColumnId, setGroupColumnId] = useState<string | null>(null);
  // The keys of `groupKey`. A group that goes away keeps its key, so it comes back closed.
  const [closedGroups, setClosedGroups] = useState(NO_CLOSED_GROUPS);
  const changeGroupColumn = (columnId: string | null): void => {
    setGroupColumnId(columnId);
    setClosedGroups(NO_CLOSED_GROUPS);
  };
  const controls = hasFullList(mode) ? mode : null;
  const groupColumns = groupColumnsOf(definition, visibility);
  const canGroup = controls !== null && groupColumns.length > 0 && rows.length >= GROUP_MIN_ROWS;
  // A grouping with no select has no effect, because the user could not remove it.
  const groupColumn = canGroup ? groupColumns.find(({ id }) => id === groupColumnId) : undefined;
  const pageSize = browserPageSize(mode, groupColumn !== undefined);
  // A hidden column cannot sort the table, so the table drops that sort.
  if (sorting.some(({ id }) => visibility[id] === false)) {
    setSorting([]);
    setPageIndex(0);
  }
  // With no visible filter column there is no input, so the user could not remove the filter.
  if (filter !== '' && filterColumnIds.length === 0) {
    setFilter('');
    setPageIndex(0);
  }
  // A hidden column cannot group the table either.
  if (groupColumnId !== null && visibility[groupColumnId] === false) changeGroupColumn(null);
  const table = useLayerTable({
    ...modeOptions(mode, pageSize),
    columns,
    data,
    getRowId: definition.rowId,
    meta: { context },
    globalFilterFn: rowMatchesFilter,
    state: { columnVisibility: visibility, sorting, globalFilter: filterValue, pagination: { pageIndex, pageSize: pageSize ?? DEFAULT_PAGE_SIZE } },
  });
  const visibleColumns = table.getVisibleLeafColumns();
  const onSort = (columnId: string): void => {
    setSorting(([current]) => [{ id: columnId, desc: current?.id === columnId && !current.desc }]);
    setPageIndex(0);
  };
  const onFilterChange = (value: string): void => {
    setFilter(value);
    setPageIndex(0);
  };
  const onGroupChange = (columnId: string | null): void => {
    changeGroupColumn(columnId);
    setPageIndex(0);
  };
  const onToggleGroup = (key: string): void => {
    setClosedGroups((current) => {
      const next = new Set(current);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  };
  const shownRows = table.getRowModel().rows;
  const matchCount = table.getFilteredRowModel().rows.length;
  const pageCount = pageSize === null ? 1 : Math.ceil(matchCount / pageSize);
  // The rows can become fewer. The table then shows the last page that exists.
  if (pageSize !== null) {
    const existing = clampPage(pageIndex, matchCount, pageSize);
    if (existing !== pageIndex) setPageIndex(existing);
  }
  const pagesName = label === undefined ? { 'aria-labelledby': labelledBy } : { 'aria-label': `${label} pages` };
  // With no href the `Pager` renders nothing, so it gets no footer element.
  const serverPager = mode.kind === 'server' && mode.pager !== null && (mode.pager.previousHref !== null || mode.pager.nextHref !== null) ? <Pager {...mode.pager} /> : null;
  const footer = pageCount > 1 ? <Pagination name={pagesName} pageIndex={pageIndex} pageCount={pageCount} onPageChange={setPageIndex} /> : serverPager;
  // A caption is the name of the table. An aria attribute would replace it.
  const name = caption === undefined ? { 'aria-label': label, 'aria-labelledby': labelledBy } : {};

  // With no rows, no `empty` prop, no toolbar and no pager, the wrapper has no child and takes no space.
  return (
    <div className="flex min-w-0 flex-col gap-3 empty:hidden">
      <Toolbar
        page={toolbar}
        filter={
          controls !== null && filterColumnIds.length > 0 ? { label: controls.filterLabel ?? 'Filter', value: filter, onValueChange: onFilterChange, shown: matchCount, total: rows.length } : null
        }
        group={canGroup ? { label: controls.groupLabel ?? 'Group by', value: groupColumn?.id ?? null, columns: groupColumns, onValueChange: onGroupChange } : null}
      />
      {rows.length === 0 ? (
        <NoRows mode={mode} empty={empty} />
      ) : matchCount === 0 ? (
        <NoMatch empty={empty} />
      ) : (
        <Table data-testid={testId} {...name}>
          {caption === undefined ? null : <caption className="text-muted-foreground mb-2 caption-top text-left text-sm">{caption}</caption>}
          <Header columns={visibleColumns} sort={controls === null ? null : { current: sorting[0], onSort }} />
          <Body
            definition={definition}
            context={context}
            rows={shownRows}
            groups={groupColumn === undefined ? null : bodyGroups(shownRows, groupColumn, closedGroups)}
            columnCount={visibleColumns.length}
            onToggleGroup={onToggleGroup}
          />
        </Table>
      )}
      {footer === null ? null : <div>{footer}</div>}
    </div>
  );
}
