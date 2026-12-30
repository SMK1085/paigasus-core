// SPDX-License-Identifier: Apache-2.0
//
// The public surface of the table layer (SMA-1133). This file has no 'use client' directive, and
// src/index.ts does not export it: a root export puts the layer into each page that uses the root.
export { DataTable } from './data-table';
export { defineDataTable } from './define';
export type {
  CellArgs,
  CellAttributes,
  ColumnHelper,
  ColumnOptions,
  DataTableColumn,
  DataTableDefinition,
  DataTableDefinitionInput,
  DataTableEmpty,
  DataTableMode,
  DataTableProps,
  GroupValue,
  RowAttributes,
} from './types';
