// SPDX-License-Identifier: Apache-2.0
//
// The keys of a table definition and the context, through DataTable (SMA-1133).
import { render, screen, within } from '@testing-library/react';
import type { ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { DataTable, defineDataTable, type DataTableMode } from '../../src/data-table/index';
import { expectNoAxeViolations } from '../axe';
import { LETTERS, lettersTable, PEOPLE, peopleTable, type Letter, type LettersContext, type Person } from './support';

const MODE: DataTableMode = { kind: 'server', pager: null };
const CONTEXT: LettersContext = { org: 'a', showOwner: true };

/** The class of the primitive that removes the border, and the class of the layer that gives it back. */
const NO_LAST_BORDER = '[&_tr:last-child]:border-0';
const LAST_BORDER = '[&_tr:last-child]:border-b';

function Letters({ rows = LETTERS, context = CONTEXT }: { readonly rows?: readonly Letter[]; readonly context?: LettersContext }): ReactElement {
  return <DataTable table={lettersTable} rows={rows} context={context} mode={MODE} label="Letters" />;
}

const orgCells = (): (string | null | undefined)[] => screen.getAllByTestId('letter-row').map((row) => within(row).getAllByRole('cell').at(-1)?.textContent);

describe('the attributes', () => {
  it('rowProps attributes are on the tr of the record', () => {
    render(<Letters />);
    const rows = screen.getAllByTestId('letter-row');
    expect(rows.map((row) => [row.tagName, row.getAttribute('data-id')])).toEqual([
      ['TR', 'l1'],
      ['TR', 'l2'],
      ['TR', 'l3'],
    ]);
  });

  it('recordProps attributes are on the tbody of the record, and each record has its own tbody', () => {
    render(<Letters />);
    const records = screen.getAllByTestId('record');
    expect(records.map((record) => [record.tagName, record.getAttribute('data-id'), record.getAttribute('data-org')])).toEqual([
      ['TBODY', 'l1', 'a'],
      ['TBODY', 'l2', 'a'],
      ['TBODY', 'l3', 'a'],
    ]);
    expect(screen.getByRole<HTMLTableElement>('table').tBodies).toHaveLength(3);
    records.forEach((record, index) => {
      expect(within(record).getByTestId('letter-row')).toHaveAttribute('data-id', LETTERS[index]?.id);
    });
  });

  it('cellProps attributes are on the td', () => {
    render(<Letters />);
    const cell = screen.getByText('org.created');
    expect(cell.tagName).toBe('TD');
    expect(cell).toHaveAttribute('id', 'event-l1');
    expect(cell).toHaveAttribute('data-org', 'a');
    expect(cell).toHaveAttribute('aria-label', 'Event l1');
    expect(cell).toHaveClass('font-mono', 'p-2');
  });
});

describe('detail', () => {
  it('renders a second tr with one td that spans all visible columns', () => {
    const { rerender } = render(<Letters />);
    const second = (): HTMLTableRowElement | undefined => screen.getAllByTestId<HTMLTableSectionElement>('record')[0]?.rows[1];
    expect(second()?.cells).toHaveLength(1);
    expect(second()?.cells[0]).toHaveTextContent('{"n":1}');
    expect(second()?.cells[0]).toHaveAttribute('colspan', '3');
    rerender(<Letters context={{ org: 'a', showOwner: false }} />);
    expect(second()?.cells[0]).toHaveAttribute('colspan', '2');
  });

  it('that returns null renders no second tr', () => {
    render(<Letters />);
    expect(screen.getAllByTestId<HTMLTableSectionElement>('record')[1]?.rows).toHaveLength(1);
  });

  it('has no axe violations', async () => {
    render(<Letters />);
    await expectNoAxeViolations();
  });
});

describe('columnVisible', () => {
  it('false removes the header and the cells of the column', () => {
    const { rerender } = render(<Letters />);
    expect(screen.getByRole('columnheader', { name: 'Owner' })).toBeInTheDocument();
    expect(screen.getByText('gateway')).toBeInTheDocument();
    rerender(<Letters context={{ org: 'a', showOwner: false }} />);
    expect(screen.getAllByRole('columnheader').map((header) => header.textContent)).toEqual(['Event type', 'Organization']);
    expect(screen.queryByText('gateway')).toBeNull();
    rerender(<Letters />);
    expect(screen.getByText('gateway')).toBeInTheDocument();
  });
});

describe('context and rows', () => {
  it('a cell reads context, and a new context object with the same rows renders the cells again', () => {
    const { rerender } = render(<Letters />);
    expect(orgCells()).toEqual(['a', 'a', 'a']);
    rerender(<Letters context={{ org: 'b', showOwner: true }} />);
    expect(orgCells()).toEqual(['b', 'b', 'b']);
  });

  it.each([
    ['server', MODE],
    ['complete', { kind: 'complete', truncated: false }],
  ] as const)('a new rows array on each render does not loop in %s mode', async (_name, mode) => {
    const onRender = vi.fn();
    const counted = defineDataTable<Person, { readonly onRender: (id: string) => void }>({
      rowId: (row) => row.id,
      columns: (col) => [
        col.accessor('name', {
          header: 'Name',
          cell: ({ row, context }) => {
            context.onRender(row.id);
            return row.original.name;
          },
        }),
      ],
      columnVisible: () => true,
    });
    const Parent = (): ReactElement => <DataTable table={counted} rows={[...PEOPLE]} context={{ onRender }} mode={mode} label="People" />;
    const rendersOfFirst = (): number => onRender.mock.calls.filter(([id]) => id === 'p01').length;

    const { rerender } = render(<Parent />);
    expect(await screen.findByText('Mira')).toBeInTheDocument();
    expect(rendersOfFirst()).toBeGreaterThan(0);
    expect(rendersOfFirst()).toBeLessThan(10);
    onRender.mockClear();
    rerender(<Parent />);
    expect(await screen.findByText('Mira')).toBeInTheDocument();
    expect(rendersOfFirst()).toBeGreaterThan(0);
    expect(rendersOfFirst()).toBeLessThan(10);
  });
});

describe('the border of the last row', () => {
  it('stays on each tbody when the table has more than one tbody', () => {
    render(<Letters />);
    for (const record of screen.getAllByTestId('record')) expect(record).toHaveClass(LAST_BORDER);
  });

  it('keeps the classes of the primitive when the table has one tbody', () => {
    const { rerender } = render(<DataTable table={peopleTable} rows={PEOPLE} mode={MODE} label="People" />);
    const only = (): HTMLTableSectionElement | undefined => screen.getByRole<HTMLTableElement>('table').tBodies[0];
    expect(only()?.className).toBe(NO_LAST_BORDER);
    rerender(<Letters rows={LETTERS.slice(0, 1)} />);
    expect(only()?.className).toBe(NO_LAST_BORDER);
  });
});
