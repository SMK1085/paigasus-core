// SPDX-License-Identifier: Apache-2.0
import { fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { ChartFrame, type FrameProps } from '../../src/charts/frame';
import { TooltipCard } from '../../src/charts/tooltip-card';
import { expectNoAxeViolations } from '../axe';

const legend = [
  { label: 'Succeeded', color: 'var(--pgs-chart-1)' },
  { label: 'Failed or refused', color: 'var(--pgs-destructive)' },
];

const rows = [
  { name: '28 Dec 2026, 13:00 UTC', values: [1200, 0] },
  { name: '28 Dec 2026, 14:00 UTC', values: [600, 300] },
  { name: '28 Dec 2026, 15:00 UTC', values: [null, null] },
];

function frame(props: Partial<FrameProps> = {}) {
  return (
    <ChartFrame
      title="Requests for each hour"
      valueLabel="Requests"
      legend={legend}
      hasMissing
      isEmpty={false}
      height={240}
      rowLabel="Hour (UTC)"
      valueHeads={['Succeeded', 'Failed or refused']}
      rows={rows}
      {...props}
    >
      <p>drawing</p>
    </ChartFrame>
  );
}

describe('ChartFrame', () => {
  it('has a table with every number', () => {
    render(frame());
    const table = screen.getByRole('table', { name: 'Requests for each hour' });
    expect(
      within(table)
        .getAllByRole('columnheader')
        .map((c) => c.textContent),
    ).toEqual(['Hour (UTC)', 'Succeeded', 'Failed or refused']);
    expect(within(table).getAllByRole('rowheader')).toHaveLength(3);
    expect(within(table).getByRole('row', { name: /13:00 UTC/ })).toHaveTextContent('1,200');
    expect(within(table).getByRole('row', { name: /15:00 UTC/ })).toHaveTextContent(/No value.*No value/);
  });

  it('keeps zero and no value different in the table', () => {
    render(frame());
    const cells = within(screen.getByRole('row', { name: /13:00 UTC/ })).getAllByRole('cell');
    expect(cells.map((c) => c.textContent)).toEqual(['1,200', '0']);
  });

  it('writes the numbers as money with format usd', () => {
    render(frame({ format: 'usd' }));
    expect(screen.getByRole('table')).toHaveTextContent('$1,200.00');
  });

  it('tells a screen reader the unit of the values, and the title only as the name of the table', () => {
    const { container } = render(frame());
    expect(screen.getByText('Unit: Requests').closest('[aria-hidden="true"]')).toBeNull();
    expect(container.querySelector('caption')).toHaveClass('sr-only');
    expect(screen.getAllByText('Requests for each hour')).toHaveLength(1);
  });

  it('gives each number to a screen reader one time', () => {
    const { container } = render(frame());
    const readable = container.cloneNode(true) as HTMLElement;
    readable.querySelectorAll('[aria-hidden="true"]').forEach((node) => node.remove());
    expect(readable.textContent?.match(/1,200/g)).toHaveLength(1);
    expect(screen.getByRole('table').closest('.sr-only')).not.toBeNull();
  });

  it('shows the one table to all users when the disclosure opens', async () => {
    const user = userEvent.setup();
    const { container } = render(frame());
    const details = container.querySelector('details')!;
    const table = screen.getByRole('table', { name: 'Requests for each hour' });
    const holder = details.nextElementSibling!;
    expect(details.open).toBe(false);
    // The table is not in <details>, so a screen reader reads it when the disclosure is closed.
    expect(table.closest('details')).toBeNull();
    expect(holder).toContainElement(table);
    // CSS hides the table while the disclosure is closed, and shows it while it is open.
    expect(details).toHaveClass('peer');
    expect(holder).toHaveClass('sr-only', 'peer-open:not-sr-only');
    await user.click(screen.getByText('Show data'));
    expect(details.open).toBe(true);
    expect(container.querySelectorAll('table')).toHaveLength(1);
  });

  it('takes the name of the disclosure from dataLabel', () => {
    const { container } = render(frame({ dataLabel: 'Show the numbers' }));
    expect(container.querySelector('summary')).toHaveTextContent('Show the numbers');
  });

  it('has no scroll container, which Chromium makes a tab stop also while it is hidden', () => {
    const { container } = render(frame());
    for (const node of container.querySelectorAll('*')) expect(node.getAttribute('class') ?? '').not.toMatch(/\boverflow-(x-|y-)?(auto|scroll)\b/);
  });

  it('shows a legend with the colour of each entry, and "No value"', () => {
    render(frame());
    const items = within(screen.getByRole('list')).getAllByRole('listitem');
    expect(items.map((i) => i.textContent)).toEqual(['Succeeded', 'Failed or refused', 'No value']);
    expect(items[0]!.querySelector('rect')).toHaveAttribute('fill', 'var(--pgs-chart-1)');
    expect(items[2]!.querySelector('rect')).toHaveAttribute('fill', 'var(--pgs-chart-no-data)');
    // A short dash, like the mark in the drawing. A square would look like the colour 'other'.
    expect(items[2]!.querySelector('rect')).toHaveAttribute('height', '1');
    expect(items[0]!.querySelector('rect')).toHaveAttribute('height', '4');
  });

  it('shows no legend with no series entry and no missing value', () => {
    render(frame({ legend: [], hasMissing: false }));
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('shows a legend for a missing value when there is no series entry', () => {
    render(frame({ legend: [] }));
    expect(within(screen.getByRole('list')).getByRole('listitem')).toHaveTextContent('No value');
  });

  it('hides the drawing from a screen reader and keeps the focus out of it', () => {
    render(frame());
    const child = screen.getByText('drawing');
    expect(child.closest('[aria-hidden="true"]')).not.toBeNull();
    // fireEvent gives false when a handler called preventDefault.
    expect(fireEvent.mouseDown(child)).toBe(false);
  });

  it('shows the empty state with the height of the chart, and no table, for no rows', () => {
    const { container } = render(frame({ isEmpty: true, rows: [], height: 180 }));
    const heading = screen.getByRole('heading', { level: 3, name: 'No data' });
    expect(heading.closest('[style]')).toHaveStyle({ height: '180px' });
    expect(container.querySelector('details')).toBeNull();
    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.queryByText('drawing')).toBeNull();
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('keeps the table in the empty state when there are rows', () => {
    const { container } = render(frame({ isEmpty: true }));
    expect(screen.getByRole('heading', { level: 3, name: 'No data' })).toBeInTheDocument();
    expect(container.querySelector('details')).not.toBeNull();
    expect(screen.getByRole('table')).toBeInTheDocument();
    expect(screen.queryByText('drawing')).toBeNull();
  });

  it('takes the title of the empty state from emptyTitle', () => {
    render(frame({ isEmpty: true, rows: [], emptyTitle: 'No requests' }));
    expect(screen.getByRole('heading', { name: 'No requests' })).toBeInTheDocument();
  });

  it('keeps two rows with the same name', () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    render(frame({ rows: [rows[0]!, rows[0]!], legend: [legend[0]!, legend[0]!], valueHeads: ['A', 'A'] }));
    expect(within(screen.getByRole('table')).getAllByRole('rowheader')).toHaveLength(2);
    expect(error).not.toHaveBeenCalled();
    error.mockRestore();
  });

  it('puts className and data-testid on the figure', () => {
    render(frame({ className: 'my-chart', 'data-testid': 'chart' }));
    expect(screen.getByTestId('chart').tagName).toBe('FIGURE');
    expect(screen.getByTestId('chart')).toHaveClass('my-chart');
  });

  it('has no axe violation', async () => {
    const { container } = render(frame());
    await expectNoAxeViolations(container);
  });
});

describe('TooltipCard', () => {
  it('shows the heading and one line for each entry, with "No value" for null', () => {
    const { container } = render(
      <TooltipCard
        heading="28 Dec 2026, 14:00 UTC"
        format="number"
        lines={[
          { label: 'Succeeded', color: 'var(--pgs-chart-1)', value: 1200 },
          { label: 'Failed', color: 'var(--pgs-destructive)', value: null },
        ]}
      />,
    );
    expect(container).toHaveTextContent('28 Dec 2026, 14:00 UTC');
    expect(screen.getAllByRole('listitem').map((i) => i.textContent)).toEqual(['Succeeded1,200', 'FailedNo value']);
    expect(container.firstElementChild).toHaveClass('bg-popover', 'text-popover-foreground', 'border-border', 'rounded-pgs');
  });
});
