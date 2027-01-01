// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The table of the logs page (SMA-1162). It gets plain rows. No header sorts.
import type { ReactElement, ReactNode } from 'react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { ZoneProvider } from '@paigasus/app-shell';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { LogsTable } from '../../app/(console)/logs/logs-table';
import type { LogRowView } from '../../app/(console)/logs/view';
import { expectNoAxeViolations } from '../support/axe';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

const inZone = (element: ReactElement) =>
  render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );

afterEach(cleanup);

const HREF = '/gateway/orgs/o/logs/r';
const ROW: LogRowView = {
  href: HREF,
  id: 'r1',
  at: '2026-12-31T10:00:05.000Z',
  result: 'succeeded',
  httpStatus: null,
  model: 'gpt',
  system: false,
  caller: { name: 'ci-bot', keyPrefix: 'pgs_1a2b' },
  place: 'Inference Gateway',
  inputTokens: 1_200,
  outputTokens: 40,
  estimated: false,
  cost: { text: '$1.50', estimated: false },
  durationMs: 12_400,
};

const headers = (): (string | null)[] => screen.getAllByRole('columnheader').map((cell) => cell.textContent);
const cells = (index = 0): (string | null)[] => {
  const row = screen.getAllByTestId('log-row')[index];
  if (row === undefined) throw new Error('no row');
  return [...row.querySelectorAll('th, td')].map((cell) => cell.textContent);
};

describe('LogsTable', () => {
  it('has the columns of an administrator, in order', async () => {
    inZone(<LogsTable rows={[ROW]} pager={null} own={false} />);
    expect(headers()).toEqual(['Time (UTC)', 'Result', 'Model', 'Caller', 'Project', 'Input tokens', 'Output tokens', 'Cost', 'Duration']);
    expect(cells()).toEqual(['31 Dec 2026, 10:00:05', 'Succeeded', 'gpt', 'ci-botpgs_1a2b', 'Inference Gateway', '1,200', '40', '$1.50', '12.4 s']);
    expect(screen.getByRole('table', { name: 'Requests' })).toBeTruthy();
    await expectNoAxeViolations();
  });

  it('keeps each value on one line, and lets the headers of the number columns take two lines', () => {
    inZone(<LogsTable rows={[{ ...ROW, estimated: true, cost: { text: '$1.50', estimated: true } }]} pager={null} own={false} />);
    const row = screen.getByTestId('log-row');
    for (const value of ['31 Dec 2026, 10:00:05', 'Succeeded', '1,200', '40', '$1.50', '12.4 s']) {
      expect(within(row).getByText(value, { exact: false }).closest('.whitespace-nowrap')).not.toBeNull();
    }
    for (const name of ['Input tokens', 'Output tokens']) expect(screen.getByRole('columnheader', { name }).className).not.toContain('whitespace-nowrap');
  });

  it('cuts a long name of a model, a caller and a project, with the whole name in a title', () => {
    const model = 'a-very-long-model-name/'.repeat(5);
    inZone(<LogsTable rows={[{ ...ROW, model, caller: { name: 'a-caller-name@example.test', keyPrefix: 'pgs_1a2b' }, place: 'A very long project name' }]} pager={null} own={false} />);
    for (const name of [model, 'a-caller-name@example.test', 'A very long project name']) {
      const element = within(screen.getByTestId('log-row')).getByText(name);
      expect(element.getAttribute('title')).toBe(name);
      expect(element.className).toContain('truncate');
      // The column shares the free width, so one long name does not make the table wide.
      expect(element.closest('td')?.className).toContain('max-w-0');
    }
  });

  it('puts the key prefix on a second line, never cut', () => {
    inZone(<LogsTable rows={[ROW]} pager={null} own={false} />);
    const prefix = screen.getByText('pgs_1a2b');
    expect(prefix.className).toContain('block');
    expect(prefix.className).not.toContain('truncate');
  });

  it('has no column Caller in the own view', () => {
    inZone(<LogsTable rows={[{ ...ROW, caller: null }]} pager={null} own />);
    expect(headers()).toEqual(['Time (UTC)', 'Result', 'Model', 'Project', 'Input tokens', 'Output tokens', 'Cost', 'Duration']);
  });

  it('has no sort button', () => {
    inZone(<LogsTable rows={[ROW]} pager={null} own={false} />);
    expect(screen.queryAllByRole('button')).toEqual([]);
  });

  it('names an error with its status, marks a system call and an estimate, and shows – for no value', () => {
    inZone(
      <LogsTable
        rows={[{ ...ROW, result: 'upstream-error', httpStatus: 502, system: true, estimated: true, cost: { text: 'No price', estimated: false }, place: null, inputTokens: null, outputTokens: null }]}
        pager={null}
        own={false}
      />,
    );
    expect(cells()).toEqual(['31 Dec 2026, 10:00:05', 'Upstream error 502', 'gptsystem', 'ci-botpgs_1a2b', '–', '–', '–', 'No price', '12.4 s']);
  });

  // The mark takes no width from the name: it is a second line, as the key prefix of a caller is.
  it('puts the mark of a system call on a second line below the model name', () => {
    inZone(<LogsTable rows={[{ ...ROW, model: 'judge-model', system: true }]} pager={null} own={false} />);
    const name = screen.getByText('judge-model');
    const mark = screen.getByText('system');
    expect(mark.className).toContain('block');
    expect(mark.parentElement).toBe(name.parentElement);
    expect(name.parentElement?.tagName).toBe('TD');
  });

  it('has no mark when each row of the list is a system call', () => {
    inZone(<LogsTable rows={[{ ...ROW, system: true }]} pager={null} own={false} mark={false} />);
    expect(screen.queryByText('system')).toBeNull();
    expect(cells()[2]).toBe('gpt');
  });

  it('marks estimated tokens and cost with est.', () => {
    inZone(<LogsTable rows={[{ ...ROW, estimated: true, cost: { text: '$1.50', estimated: true } }]} pager={null} own={false} />);
    expect(cells().slice(5, 8)).toEqual(['1,200est.', '40est.', '$1.50est.']);
  });

  it('shows a hidden character of a model name as a code, isolated from the text around it', () => {
    inZone(<LogsTable rows={[{ ...ROW, model: 'gpt\u202Elaiv' }]} pager={null} own={false} />);
    const name = within(screen.getByTestId('log-row')).getByText('gpt[U+202E]laiv');
    expect(name.tagName).toBe('BDI');
  });

  it('links the time of a row to its record', () => {
    inZone(<LogsTable rows={[ROW]} pager={null} own={false} />);
    const header = screen.getByTestId('log-row').querySelector('th');
    expect(header?.querySelector('a')?.getAttribute('href')).toBe('/orgs/o/logs/r');
    expect(header?.querySelector('a time')).not.toBeNull();
  });
});
