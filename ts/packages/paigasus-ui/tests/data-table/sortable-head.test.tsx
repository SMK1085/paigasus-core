// SPDX-License-Identifier: Apache-2.0
//
// The sort button of a column header of DataTable (SMA-1110, SMA-1138).
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { Table, TableBody, TableCell, TableHeader, TableRow } from '../../src/components/table';
import { SortableTableHead } from '../../src/data-table/sortable-head';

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
