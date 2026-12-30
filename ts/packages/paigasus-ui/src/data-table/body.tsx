// SPDX-License-Identifier: Apache-2.0
'use client';

import { FlexRender, type Cell, type Row } from '@tanstack/react-table';
import type { ReactElement } from 'react';
import { TableBody, TableCell, TableRow } from '../components/table';
import { cn } from '../lib/cn';
import { isAbsent } from '../lib/is-absent';
import type { ResolvedDefinition } from './define';
import type { LayerFeatures, LayerRow } from './features';
import { elementKeys } from './view';

export type LayerTableRow = Row<LayerFeatures, LayerRow>;

export type BodyProps = {
  readonly definition: ResolvedDefinition;
  readonly context: unknown;
  /** The rows to show, in their order. */
  readonly rows: readonly LayerTableRow[];
  /** The number of visible columns. A detail cell spans all of them. */
  readonly columnCount: number;
};

/** `TableBody` removes the border of its last row. This class gives it back between two bodies. */
const KEEP_LAST_BORDER = '[&_tr:last-child]:border-b';

function BodyCell({ cell, context }: { readonly cell: Cell<LayerFeatures, LayerRow>; readonly context: unknown }): ReactElement {
  const options = cell.column.columnDef.meta?.options;
  const { className, ...attributes } = options?.cellProps?.(cell.row.original, context) ?? {};
  const align = options?.align === 'end' ? 'text-right' : undefined;
  const content = <FlexRender cell={cell} />;
  return options?.rowHeader === true ? (
    <th {...attributes} scope="row" className={cn('p-2 text-left align-middle font-medium', align, className)}>
      {content}
    </th>
  ) : (
    <TableCell {...attributes} className={cn(align, className)}>
      {content}
    </TableCell>
  );
}

function RecordRow({ row, definition, context }: { readonly row: LayerTableRow; readonly definition: ResolvedDefinition; readonly context: unknown }): ReactElement {
  return (
    <TableRow {...definition.rowProps?.(row.original, context)}>
      {row.getVisibleCells().map((cell) => (
        <BodyCell key={cell.id} cell={cell} context={context} />
      ))}
    </TableRow>
  );
}

/** One record of a table with `detail`: its row, and the detail area if the record has one. */
function RecordBody({ row, definition, context, columnCount, keepLastBorder }: Omit<BodyProps, 'rows'> & { readonly row: LayerTableRow; readonly keepLastBorder: boolean }): ReactElement {
  const { className, ...attributes } = definition.recordProps?.(row.original, context) ?? {};
  const detail = definition.detail?.(row.original, context);
  return (
    <TableBody {...attributes} className={cn(keepLastBorder && KEEP_LAST_BORDER, className)}>
      <RecordRow row={row} definition={definition} context={context} />
      {isAbsent(detail) ? null : (
        <TableRow>
          <TableCell colSpan={columnCount}>{detail}</TableCell>
        </TableRow>
      )}
    </TableBody>
  );
}

/** One `<tbody>` for all rows, or one for each record when the definition has `detail`. */
export function Body({ definition, context, rows, columnCount }: BodyProps): ReactElement {
  const keys = elementKeys(rows.map((row) => row.id));
  if (definition.detail === undefined) {
    return (
      <TableBody>
        {rows.map((row, index) => (
          <RecordRow key={keys[index]} row={row} definition={definition} context={context} />
        ))}
      </TableBody>
    );
  }
  return (
    <>
      {rows.map((row, index) => (
        <RecordBody key={keys[index]} row={row} definition={definition} context={context} columnCount={columnCount} keepLastBorder={rows.length > 1} />
      ))}
    </>
  );
}
