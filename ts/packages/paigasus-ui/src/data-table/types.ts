// SPDX-License-Identifier: Apache-2.0
//
// The public types of the table layer (SMA-1133). This file has no directive, no runtime code and no
// import of the library, so a server module can read it.
import type { ReactNode } from 'react';
import type { PagerProps } from '../components/pager';

export type GroupValue = string | number | null;

/** Attributes of a `<td>`. */
export type CellAttributes = {
  readonly className?: string;
  readonly id?: string;
} & { readonly [key: `data-${string}` | `aria-${string}`]: string | undefined };

/** Attributes of a `<tr>` or of the `<tbody>` of a record. */
export type RowAttributes = CellAttributes;

/** `row.original` is the row object. `getValue()` gives the accessor value. `context` is the prop of `DataTable`. */
export type CellArgs<Row, Context, Value> = {
  readonly row: { readonly id: string; readonly original: Row };
  readonly getValue: () => Value;
  readonly context: Context;
};

/** The options of a column. A column takes these options and no option of the library. */
export type ColumnOptions<Row, Context, Value> = {
  /** Required for a function accessor and for `col.display`. A key accessor uses its key. */
  readonly id?: string;
  /** A text, because the sort button, the group control and the group row use it. */
  readonly header: string;
  /** The renderer. The default prints the value. */
  readonly cell?: (args: CellArgs<Row, Context, Value>) => ReactNode;
  /** The column can sort the table. The sort uses the accessor value. An absent value or an empty text is last. */
  readonly sort?: boolean;
  /** The text filter reads this column while it is visible. */
  readonly filter?: boolean;
  /** The text that the filter reads. The default is the accessor value as text. */
  readonly filterText?: (row: Row) => string;
  /** The column can group the table. */
  readonly group?: boolean;
  /** The value that makes the groups. The default is the accessor value. */
  readonly groupValue?: (row: Row) => GroupValue;
  /** The text of a group value. The default is the value as text. A `null` or empty value, or a number that is not finite, always has the text 'None'. */
  readonly groupLabel?: (value: GroupValue) => string;
  /** The header text is only for assistive technology. */
  readonly headerHidden?: boolean;
  /** The cell is a `<th scope="row">`. */
  readonly rowHeader?: boolean;
  /** The text alignment of the header and the cells. */
  readonly align?: 'start' | 'end';
  /**
   * `true`: the header and the cells stay on one line. `'cells'`: the cells stay on one line, and the
   * header wraps below the width `sm`. A table that is then too wide scrolls to the side.
   */
  readonly nowrap?: boolean | 'cells';
  readonly cellProps?: (row: Row, context: Context) => CellAttributes;
};

/** Opaque. Make one with the column helper. */
export type DataTableColumn<Row, Context> = { readonly __row?: Row; readonly __context?: Context };

export type ColumnHelper<Row, Context> = {
  /** A column that reads one key of the row. */
  accessor<Key extends keyof Row & string>(key: Key, options: ColumnOptions<Row, Context, Row[Key]>): DataTableColumn<Row, Context>;
  /** A column that computes its value. It needs an `id`. */
  accessor<Value>(fn: (row: Row) => Value, options: ColumnOptions<Row, Context, Value> & { readonly id: string }): DataTableColumn<Row, Context>;
  /** A column with no value, for example for row actions. It cannot sort, filter or group. */
  display(options: Omit<ColumnOptions<Row, Context, undefined>, 'sort' | 'filter' | 'filterText' | 'group' | 'groupValue' | 'groupLabel'> & { readonly id: string }): DataTableColumn<Row, Context>;
};

export type DataTableDefinitionInput<Row, Context> = {
  /** A stable id. */
  readonly rowId: (row: Row) => string;
  readonly columns: (col: ColumnHelper<Row, Context>) => readonly DataTableColumn<Row, Context>[];
  /** Attributes of the `<tr>` of a record. */
  readonly rowProps?: (row: Row, context: Context) => RowAttributes;
  /** A detail area below the row. `null` means no area for this row. */
  readonly detail?: (row: Row, context: Context) => ReactNode;
  /** Attributes of the `<tbody>` of a record. Only with `detail`. */
  readonly recordProps?: (row: Row, context: Context) => RowAttributes;
  /** Hides a column on a condition. */
  readonly columnVisible?: (columnId: string, context: Context) => boolean;
};

/** Opaque. Only `DataTable` reads it. */
export type DataTableDefinition<Row, Context> = { readonly __row?: Row; readonly __context?: Context };

export type DataTableMode =
  | {
      /** The browser has all rows of the list, or the part that the server did not cut. */
      readonly kind: 'complete';
      /** True when the server cut the list. The table then has no sort, no filter and no grouping. */
      readonly truncated: boolean;
      /** The default is 50. It also replaces a number below 1 and a number that is not finite. */
      readonly pageSize?: number;
      /** The default is 'Filter'. */
      readonly filterLabel?: string;
      /** The default is 'Group by'. */
      readonly groupLabel?: string;
    }
  | {
      /** The browser has one page of the list. */
      readonly kind: 'server';
      /** `null` means that the table has no pages. */
      readonly pager: PagerProps | null;
    };

export type DataTableEmpty = {
  readonly title: string;
  readonly description?: string;
  /** The default is 3. */
  readonly headingLevel?: 2 | 3 | 4;
};

/**
 * The definition alone decides the types of the row and the context. `NoInfer` stops `rows` and
 * `context` from making them wider, so a row with a missing field is a type error.
 */
export type DataTableProps<Row, Context> = {
  readonly table: DataTableDefinition<Row, Context>;
  readonly rows: readonly NoInfer<Row>[];
  readonly mode: DataTableMode;
  readonly caption?: string;
  readonly empty?: DataTableEmpty;
  /** Controls of the page above the table, for example a server filter form. */
  readonly toolbar?: ReactNode;
  readonly 'data-testid'?: string;
} & ({ readonly label: string; readonly labelledBy?: never } | { readonly labelledBy: string; readonly label?: never }) &
  (undefined extends Context ? { readonly context?: NoInfer<Context> } : { readonly context: NoInfer<Context> });
