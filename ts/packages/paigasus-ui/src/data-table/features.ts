// SPDX-License-Identifier: Apache-2.0
'use client';

import {
  columnFilteringFeature,
  columnGroupingFeature,
  columnVisibilityFeature,
  createExpandedRowModel,
  createFilteredRowModel,
  createGroupedRowModel,
  createPaginatedRowModel,
  createSortedRowModel,
  createTableHook,
  globalFilteringFeature,
  metaHelper,
  rowExpandingFeature,
  rowPaginationFeature,
  rowSortingFeature,
  tableFeatures,
} from '@tanstack/react-table';
import type { ColumnOptions } from './types';

/**
 * A row inside the layer. The library needs a record type, and the public types have a free `Row`.
 * `defineDataTable` and `DataTable` are the two places that change from one to the other.
 */
export type LayerRow = Record<string, unknown>;

/** The options of the column, as the console wrote them. */
export type LayerColumnMeta = { readonly options: ColumnOptions<LayerRow, unknown, unknown> };

/** `DataTable` puts its `context` prop here. The cells read it on each render. */
export type LayerTableMeta = { readonly context: unknown };

const features = tableFeatures({
  // The library requires the column filter feature for the global filter and for the filtered rows.
  columnFilteringFeature,
  globalFilteringFeature,
  rowSortingFeature,
  columnGroupingFeature,
  rowExpandingFeature,
  rowPaginationFeature,
  columnVisibilityFeature,
  filteredRowModel: createFilteredRowModel(),
  sortedRowModel: createSortedRowModel(),
  groupedRowModel: createGroupedRowModel(),
  expandedRowModel: createExpandedRowModel(),
  paginatedRowModel: createPaginatedRowModel(),
  columnMeta: metaHelper<LayerColumnMeta>(),
  tableMeta: metaHelper<LayerTableMeta>(),
});

export type LayerFeatures = typeof features;

/** The one table hook and the one column helper of the layer. */
export const { useAppTable: useLayerTable, createAppColumnHelper: layerColumnHelper } = createTableHook({ features });
