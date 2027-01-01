// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { DateTime } from '../src/components/date-time';
import { formatAxisDay, formatAxisHour, formatDate, formatDateTime } from '../src/lib/date-time';

describe('formatDateTime and formatDate', () => {
  it.each([
    ['2026-12-29T15:24:59.999Z', '29 Dec 2026, 15:24 UTC'],
    ['2026-09-05T00:07:00Z', '5 Sep 2026, 00:07 UTC'],
    ['2026-12-29T00:30:00+02:00', '28 Dec 2026, 22:30 UTC'],
    ['2026-12-17', '17 Dec 2026, 00:00 UTC'],
  ])('formats %s', (value, expected) => {
    expect(formatDateTime(value)).toBe(expected);
    expect(formatDateTime(new Date(value))).toBe(expected);
    expect(formatDateTime(Date.parse(value))).toBe(expected);
  });

  it('formats a date only', () => {
    expect(formatDate('2026-12-17')).toBe('17 Dec 2026');
    expect(formatDate('2026-12-17T23:59:59Z')).toBe('17 Dec 2026');
  });

  it.each(['', 'soon', '2026-12-29T15:24:00', '2026-13-01', '2026-02-30', '2026-02-29T12:00:00Z', Number.NaN, 8.7e15, Date.UTC(10000, 0, 1)])('gives null for %s', (value) => {
    expect(formatDateTime(value)).toBeNull();
    expect(formatDate(value)).toBeNull();
  });
});

describe('formatAxisHour and formatAxisDay', () => {
  it('gives the short texts of a chart axis', () => {
    expect(formatAxisHour('2026-12-28T14:00:00Z')).toBe('14:00');
    expect(formatAxisHour('2026-12-28T00:05:00+02:00')).toBe('22:05');
    expect(formatAxisDay('2026-09-05T00:00:00Z')).toBe('5 Sep');
  });

  it('gives null for a bad value', () => {
    expect(formatAxisHour('soon')).toBeNull();
    expect(formatAxisDay('soon')).toBeNull();
  });
});

describe('DateTime', () => {
  it('renders a time element with the exact time', () => {
    render(<DateTime value="2026-12-29T15:24:59Z" />);
    const time = screen.getByText('29 Dec 2026, 15:24 UTC');
    expect(time.tagName).toBe('TIME');
    expect(time).toHaveAttribute('datetime', '2026-12-29T15:24:59Z');
    expect(time).toHaveAttribute('title', '2026-12-29T15:24:59Z');
  });

  it('renders the date part with dateOnly', () => {
    render(<DateTime value="2026-12-29T15:24:59Z" dateOnly />);
    expect(screen.getByText('29 Dec 2026')).toHaveAttribute('datetime', '2026-12-29');
  });

  it('renders the fallback, and no time element, for null and for a bad value', () => {
    const { container } = render(
      <>
        <DateTime value={null} />
        <DateTime value="soon" fallback="Unknown" />
      </>,
    );
    expect(container.querySelector('time')).toBeNull();
    expect(container).toHaveTextContent('—Unknown');
  });
});

describe('seconds', () => {
  it('shows the seconds only on request', () => {
    expect(formatDateTime('2026-12-29T15:24:07Z', { seconds: true })).toBe('29 Dec 2026, 15:24:07 UTC');
    expect(formatDateTime('2026-12-29T15:24:07Z')).toBe('29 Dec 2026, 15:24 UTC');
  });

  it('gives DateTime the seconds, and a date only value keeps no time', () => {
    expect(renderToStaticMarkup(<DateTime value="2026-12-29T15:24:07Z" seconds />)).toContain('29 Dec 2026, 15:24:07 UTC');
    expect(renderToStaticMarkup(<DateTime value="2026-12-29T15:24:07Z" seconds dateOnly />)).toContain('>29 Dec 2026<');
  });
});

describe('zone', () => {
  it('leaves out UTC for a text whose column header or label names it', () => {
    expect(formatDateTime('2026-12-29T15:24:07Z', { seconds: true, zone: false })).toBe('29 Dec 2026, 15:24:07');
    const html = renderToStaticMarkup(<DateTime value="2026-12-29T15:24:07Z" seconds zone={false} />);
    expect(html).toContain('>29 Dec 2026, 15:24:07<');
    expect(html).toContain('title="2026-12-29T15:24:07Z"');
  });
});
