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

export type ToolbarProps = {
  /** The controls of the page: the `toolbar` prop of `DataTable`. */
  readonly page: ReactNode;
  /** `null` when the table has no text filter. */
  readonly filter: TextFilterProps | null;
};

/**
 * The text filter. It has the rules of `TableFilter`, which has a different count text. The input is
 * absent while the table is short and the value is empty. After the input showed, it stays, so it
 * never goes away under the focus of the user.
 */
function TextFilter({ label, value, onValueChange, shown, total }: TextFilterProps): ReactElement | null {
  const id = useId();
  const [wasShown, setWasShown] = useState(false);
  const visible = wasShown || total > FILTER_MIN_ROWS || value !== '';
  if (visible && !wasShown) setWasShown(true);
  if (!visible) return null;
  return (
    <div className="flex flex-wrap items-end gap-3">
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
      <p aria-live="polite" className="text-muted-foreground text-sm">
        {value === '' ? '' : `${String(shown)} of ${String(total)} match`}
      </p>
    </div>
  );
}

/** The controls above the table. */
export function Toolbar({ page, filter }: ToolbarProps): ReactElement {
  return (
    <>
      {page}
      {filter === null ? null : <TextFilter {...filter} />}
    </>
  );
}
