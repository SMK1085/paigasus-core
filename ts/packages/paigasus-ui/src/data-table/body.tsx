// SPDX-License-Identifier: Apache-2.0
'use client';

import { FlexRender, type Cell, type Row } from '@tanstack/react-table';
import { Fragment, type ReactElement } from 'react';
import { TableBody, TableCell, TableRow } from '../components/table';
import { cn } from '../lib/cn';
import { isAbsent } from '../lib/is-absent';
import type { ResolvedDefinition } from './define';
import type { LayerFeatures, LayerRow } from './features';
import { elementKeys } from './view';

export type LayerTableRow = Row<LayerFeatures, LayerRow>;

export type BodyGroup = {
  /** Unique in the table. */
  readonly key: string;
  /** The text of the header row. */
  readonly header: string;
  readonly open: boolean;
  readonly rows: readonly LayerTableRow[];
};

export type BodyProps = {
  readonly definition: ResolvedDefinition;
  readonly context: unknown;
  /** The rows to show, in their order. With `groups`, the rows of all groups, open and closed. */
  readonly rows: readonly LayerTableRow[];
  /** The groups in their order, or `null` when the table has no grouping. */
  readonly groups: readonly BodyGroup[] | null;
  readonly onToggleGroup: (key: string) => void;
  /** The number of visible columns. A detail cell spans all of them. */
  readonly columnCount: number;
};

/** `TableBody` removes the border of its last row. This class gives it back between two bodies. */
const KEEP_LAST_BORDER = '[&_tr:last-child]:border-b';

function BodyCell({ cell, context }: { readonly cell: Cell<LayerFeatures, LayerRow>; readonly context: unknown }): ReactElement {
  const options = cell.column.columnDef.meta?.options;
  const { className, ...attributes } = options?.cellProps?.(cell.row.original, context) ?? {};
  const align = options?.align === 'end' ? 'text-right' : undefined;
  const wrap = options?.nowrap === true || options?.nowrap === 'cells' ? 'whitespace-nowrap' : undefined;
  const content = <FlexRender cell={cell} />;
  return options?.rowHeader === true ? (
    <th {...attributes} scope="row" className={cn('p-2 text-left align-middle font-medium', align, wrap, className)}>
      {content}
    </th>
  ) : (
    <TableCell {...attributes} className={cn(align, wrap, className)}>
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
function RecordBody({
  row,
  definition,
  context,
  columnCount,
  keepLastBorder,
}: Omit<BodyProps, 'rows' | 'groups' | 'onToggleGroup'> & { readonly row: LayerTableRow; readonly keepLastBorder: boolean }): ReactElement {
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

/** The header row of a group. Its button opens and closes the group. */
function GroupHeaderRow({
  group,
  scope,
  columnCount,
  onToggle,
}: {
  readonly group: BodyGroup;
  readonly scope: 'rowgroup' | undefined;
  readonly columnCount: number;
  readonly onToggle: (key: string) => void;
}): ReactElement {
  return (
    <TableRow className="bg-muted/50">
      <th scope={scope} colSpan={columnCount} className="p-2 text-left align-middle font-medium">
        <button
          type="button"
          aria-expanded={group.open}
          onClick={() => {
            onToggle(group.key);
          }}
          className="focus-visible:ring-ring rounded-pgs inline-flex items-center gap-1 text-left font-medium focus-visible:ring-1 focus-visible:outline-hidden"
        >
          <span aria-hidden="true">{group.open ? '▾' : '▸'}</span>
          {group.header}
        </button>
      </th>
    </TableRow>
  );
}

/**
 * The bodies of the table. With no grouping: one `<tbody>`, or one for each record when the definition
 * has `detail`. With a grouping: one `<tbody>` for each group, with its header row first. With both, the
 * header row of a group has its own `<tbody>`, and each record keeps its own `<tbody>`.
 */
export function Body({ definition, context, rows, groups, columnCount, onToggleGroup }: BodyProps): ReactElement {
  const hasDetail = definition.detail !== undefined;
  // The keys come from all rows, so a repeated id has a different key in each group too.
  const keys = elementKeys(rows.map((row) => row.id));
  const keyOf = new Map(rows.map((row, index) => [row, keys[index]]));
  const recordRows = (members: readonly LayerTableRow[]): ReactElement[] => members.map((row) => <RecordRow key={keyOf.get(row)} row={row} definition={definition} context={context} />);
  const recordBodies = (members: readonly LayerTableRow[], keepLastBorder: boolean): ReactElement[] =>
    members.map((row) => <RecordBody key={keyOf.get(row)} row={row} definition={definition} context={context} columnCount={columnCount} keepLastBorder={keepLastBorder} />);

  if (groups === null) return hasDetail ? <>{recordBodies(rows, rows.length > 1)}</> : <TableBody>{recordRows(rows)}</TableBody>;

  const shownRecords = groups.reduce((count, group) => count + (group.open ? group.rows.length : 0), 0);
  const keepLastBorder = groups.length + (hasDetail ? shownRecords : 0) > 1;
  return (
    <>
      {groups.map((group) => {
        const members = group.open ? group.rows : [];
        return (
          <Fragment key={group.key}>
            <TableBody className={cn(keepLastBorder && KEEP_LAST_BORDER)}>
              {/* A scope of `rowgroup` applies to one tbody. With `detail`, the records are in other bodies. */}
              <GroupHeaderRow group={group} scope={hasDetail ? undefined : 'rowgroup'} columnCount={columnCount} onToggle={onToggleGroup} />
              {hasDetail ? null : recordRows(members)}
            </TableBody>
            {hasDetail ? recordBodies(members, keepLastBorder) : null}
          </Fragment>
        );
      })}
    </>
  );
}
