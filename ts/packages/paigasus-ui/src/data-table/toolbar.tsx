// SPDX-License-Identifier: Apache-2.0
'use client';

import { useId, useState, type ReactElement, type ReactNode } from 'react';
import { Input, Label } from '../components/form';
import { FILTER_MIN_ROWS } from '../components/table-filter';

export type TextFilterProps = {
  readonly label: string;
  readonly value: string;
  readonly onValueChange: (value: string) => void;
  /** The number of rows that match. */
  readonly shown: number;
  /** The number of rows before the filter. */
  readonly total: number;
};

export type GroupSelectProps = {
  readonly label: string;
  /** The id of the group column, or `null` for no grouping. */
  readonly value: string | null;
  readonly columns: readonly { readonly id: string; readonly header: string }[];
  readonly onValueChange: (columnId: string | null) => void;
};

export type ToolbarProps = {
  /** The controls of the page: the `toolbar` prop of `DataTable`. */
  readonly page: ReactNode;
  /** `null` when the table has no text filter. */
  readonly filter: TextFilterProps | null;
  /** `null` when the user cannot group the table. */
  readonly group: GroupSelectProps | null;
};

/**
 * True when the text filter shows. It has the rules of `TableFilter`, which has a different count text.
 * The input is absent while the table is short and the value is empty. After the input showed, it
 * stays, so it never goes away under the focus of the user.
 */
function useFilterShows(filter: TextFilterProps | null): boolean {
  const [wasShown, setWasShown] = useState(false);
  if (filter === null) return false;
  const visible = wasShown || filter.total > FILTER_MIN_ROWS || filter.value !== '';
  if (visible && !wasShown) setWasShown(true);
  return visible;
}

function FilterInput({ label, value, onValueChange }: TextFilterProps): ReactElement {
  const id = useId();
  return (
    <div className="flex w-full max-w-xs flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Input
        id={id}
        type="search"
        value={value}
        onChange={(event) => {
          onValueChange(event.target.value);
        }}
      />
    </div>
  );
}

function GroupSelect({ label, value, columns, onValueChange }: GroupSelectProps): ReactElement {
  const id = useId();
  return (
    <div className="flex max-w-full flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      <select
        id={id}
        value={value ?? ''}
        onChange={(event) => {
          onValueChange(event.target.value === '' ? null : event.target.value);
        }}
        className="border-input bg-background text-foreground focus-visible:ring-ring rounded-pgs h-9 max-w-full border px-2 text-sm shadow-sm focus-visible:ring-1 focus-visible:outline-hidden"
      >
        <option value="">No grouping</option>
        {columns.map((column) => (
          <option key={column.id} value={column.id}>
            {column.header}
          </option>
        ))}
      </select>
    </div>
  );
}

/** The controls above the table. The text filter and the group select are in one row. */
export function Toolbar({ page, filter, group }: ToolbarProps): ReactElement {
  const shownFilter = useFilterShows(filter) ? filter : null;
  return (
    <>
      {page}
      {shownFilter === null && group === null ? null : (
        <div className="flex flex-wrap items-end gap-3">
          {shownFilter === null ? null : <FilterInput {...shownFilter} />}
          {group === null ? null : <GroupSelect {...group} />}
          {shownFilter === null ? null : (
            <p aria-live="polite" className="text-muted-foreground text-sm">
              {shownFilter.value === '' ? '' : `${String(shownFilter.shown)} of ${String(shownFilter.total)} match`}
            </p>
          )}
        </div>
      )}
    </>
  );
}
