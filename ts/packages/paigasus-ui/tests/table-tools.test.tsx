// SPDX-License-Identifier: Apache-2.0
import { act, render, renderHook, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { SortableTableHead } from '../src/components/sortable-table-head';
import { Table, TableBody, TableCell, TableHeader, TableRow } from '../src/components/table';
import { FILTER_MIN_ROWS, TableFilter } from '../src/components/table-filter';
import { useTableView } from '../src/lib/use-table-view';

type Row = { readonly id: string; readonly name: string; readonly size: number | null };
const ROWS: readonly Row[] = [
  { id: '1', name: 'key 10', size: 5 },
  { id: '2', name: 'Key 9', size: null },
  { id: '3', name: 'älter', size: 1 },
];
const OPTIONS = { columns: { name: (r: Row) => r.name, size: (r: Row) => r.size }, filterText: (r: Row) => r.name };
const ids = (view: { readonly rows: readonly Row[] }): string => view.rows.map((r) => r.id).join();

describe('useTableView', () => {
  it('keeps the server order until the first sort', () => {
    const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
    expect(ids(result.current)).toBe('1,2,3');
    expect(result.current.sortProps('name').direction).toBeNull();
  });

  it('sorts text with numbers and no case, and turns on the second click', () => {
    const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
    act(() => {
      result.current.sortProps('name').onSort();
    });
    expect(ids(result.current)).toBe('3,2,1');
    expect(result.current.sortProps('name').direction).toBe('ascending');
    act(() => {
      result.current.sortProps('name').onSort();
    });
    expect(ids(result.current)).toBe('1,2,3');
    expect(result.current.sortProps('name').direction).toBe('descending');
  });

  it('starts ascending on a click on another column', () => {
    const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
    act(() => {
      result.current.sortProps('name').onSort();
    });
    act(() => {
      result.current.sortProps('name').onSort();
    });
    act(() => {
      result.current.sortProps('size').onSort();
    });
    expect(result.current.sortProps('size').direction).toBe('ascending');
    expect(result.current.sortProps('name').direction).toBeNull();
    expect(ids(result.current)).toBe('3,1,2');
  });

  it('keeps null last in both directions', () => {
    const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
    act(() => {
      result.current.sortProps('size').onSort();
    });
    expect(ids(result.current)).toBe('3,1,2');
    act(() => {
      result.current.sortProps('size').onSort();
    });
    expect(ids(result.current)).toBe('1,3,2');
  });

  it('filters with no case and ignores outer white space', () => {
    const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
    act(() => {
      result.current.setFilter('  KEY ');
    });
    expect(ids(result.current)).toBe('1,2');
    expect(result.current.filter).toBe('  KEY ');
  });

  it('keeps the sort and the filter for new rows, and keeps the server order of equal values', () => {
    const { result, rerender } = renderHook(({ rows }) => useTableView(rows, OPTIONS), { initialProps: { rows: ROWS } });
    act(() => {
      result.current.sortProps('size').onSort();
    });
    act(() => {
      result.current.setFilter('key');
    });
    rerender({
      rows: [
        { id: '4', name: 'key b', size: 2 },
        { id: '5', name: 'other', size: 0 },
        { id: '6', name: 'key a', size: 2 },
      ],
    });
    expect(ids(result.current)).toBe('4,6');
    expect(result.current.sortProps('size').direction).toBe('ascending');
    act(() => {
      result.current.sortProps('size').onSort();
    });
    expect(ids(result.current)).toBe('4,6');
  });

  it('does not change the input array', () => {
    const frozen = Object.freeze([...ROWS]);
    const { result } = renderHook(() => useTableView(frozen, OPTIONS));
    act(() => {
      result.current.sortProps('name').onSort();
    });
    expect(ids(result.current)).toBe('3,2,1');
    expect(frozen.map((r) => r.id).join()).toBe('1,2,3');
  });
});

describe('SortableTableHead', () => {
  function Fixture({ direction, onSort }: { readonly direction: 'ascending' | 'descending' | null; readonly onSort: () => void }) {
    return (
      <Table>
        <TableHeader>
          <TableRow>
            <SortableTableHead label="Name" direction={direction} onSort={onSort} />
          </TableRow>
        </TableHeader>
        <TableBody>
          <TableRow>
            <TableCell>key 10</TableCell>
          </TableRow>
        </TableBody>
      </Table>
    );
  }

  it('has aria-sort only with a direction', () => {
    const { rerender } = render(<Fixture direction={null} onSort={() => {}} />);
    expect(screen.getByRole('columnheader', { name: 'Name' })).not.toHaveAttribute('aria-sort');
    rerender(<Fixture direction="descending" onSort={() => {}} />);
    expect(screen.getByRole('columnheader', { name: 'Name' })).toHaveAttribute('aria-sort', 'descending');
    expect(screen.getByRole('button', { name: 'Name' })).toBeInTheDocument();
  });

  it('calls onSort from the keyboard', async () => {
    const user = userEvent.setup();
    const onSort = vi.fn();
    render(<Fixture direction={null} onSort={onSort} />);
    await user.tab();
    expect(screen.getByRole('button', { name: 'Name' })).toHaveFocus();
    await user.keyboard('{Enter}');
    expect(onSort).toHaveBeenCalledTimes(1);
  });
});

describe('TableFilter', () => {
  const props = { label: 'Filter keys', onValueChange: () => {}, shown: 3 };

  it('is null while the table is short and the value is empty', () => {
    expect(FILTER_MIN_ROWS).toBe(10);
    const { container } = render(<TableFilter {...props} value="" total={10} />);
    expect(container).toBeEmptyDOMElement();
  });

  it('is present for a long table, with no count text', () => {
    render(<TableFilter {...props} value="" total={11} />);
    expect(screen.getByRole('searchbox', { name: 'Filter keys' })).toBeInTheDocument();
    expect(screen.queryByText(/shown/)).not.toBeInTheDocument();
  });

  it('is present for a short table with a value, and shows the count politely', () => {
    render(<TableFilter {...props} value="k" total={10} />);
    expect(screen.getByRole('searchbox', { name: 'Filter keys' })).toHaveValue('k');
    expect(screen.getByText('3 of 10 shown')).toHaveAttribute('aria-live', 'polite');
  });

  it('reports the typed value', async () => {
    const user = userEvent.setup();
    const onValueChange = vi.fn();
    render(<TableFilter {...props} onValueChange={onValueChange} value="" total={11} />);
    await user.type(screen.getByRole('searchbox'), 'a');
    expect(onValueChange).toHaveBeenCalledWith('a');
  });

  it('stays, with the focus, after it was shown and the table becomes short', async () => {
    const user = userEvent.setup();
    function Stateful({ total }: { readonly total: number }) {
      const [value, setValue] = useState('');
      return <TableFilter label="Filter keys" value={value} onValueChange={setValue} shown={3} total={total} />;
    }
    const { rerender } = render(<Stateful total={11} />);
    const input = screen.getByRole('searchbox');
    await user.type(input, 'k');
    rerender(<Stateful total={10} />);
    await user.clear(input);
    expect(input).toBeInTheDocument();
    expect(input).toHaveFocus();
    expect(input).toHaveValue('');
  });
});

describe('table tools together', () => {
  function Fixture() {
    const view = useTableView(ROWS, OPTIONS);
    return (
      <>
        <TableFilter label="Filter keys" value={view.filter} onValueChange={view.setFilter} shown={view.rows.length} total={12} />
        <Table>
          <TableHeader>
            <TableRow>
              <SortableTableHead label="Name" {...view.sortProps('name')} />
            </TableRow>
          </TableHeader>
          <TableBody>
            {view.rows.map((row) => (
              <TableRow key={row.id}>
                <TableCell>{row.name}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </>
    );
  }

  it('has no axe violations with a filter and a sorted column', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    await user.click(screen.getByRole('button', { name: 'Name' }));
    await user.type(screen.getByRole('searchbox'), 'key');
    expect(screen.getByText('2 of 12 shown')).toBeInTheDocument();
    await expectNoAxeViolations();
  });

  it('keeps the filter visible when no row matches', async () => {
    const user = userEvent.setup();
    render(<Fixture />);
    await user.type(screen.getByRole('searchbox'), 'zzz');
    expect(screen.getByText('0 of 12 shown')).toBeInTheDocument();
    expect(screen.getByRole('searchbox')).toBeInTheDocument();
  });
});
