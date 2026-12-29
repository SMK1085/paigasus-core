// SPDX-License-Identifier: Apache-2.0
'use client';

import { useId, type ReactElement } from 'react';
import { Input, Label } from './form';

/** A table with this number of rows, or fewer, has no filter. */
export const FILTER_MIN_ROWS = 10;

export type TableFilterProps = {
  /** For example 'Filter models'. */
  readonly label: string;
  readonly value: string;
  readonly onValueChange: (value: string) => void;
  readonly shown: number;
  readonly total: number;
};

/**
 * The filter input of a complete table. It is null while total <= FILTER_MIN_ROWS and the value is
 * empty, so a user can always clear a value. The live region stays in the page while the input does,
 * so assistive technology announces the count when it changes.
 */
export function TableFilter({ label, value, onValueChange, shown, total }: TableFilterProps): ReactElement | null {
  const id = useId();
  if (total <= FILTER_MIN_ROWS && value === '') return null;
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
        {value === '' ? '' : `${String(shown)} of ${String(total)} shown`}
      </p>
    </div>
  );
}
