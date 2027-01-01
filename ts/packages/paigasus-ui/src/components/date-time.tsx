// SPDX-License-Identifier: Apache-2.0
import type { ReactElement, ReactNode } from 'react';
import { formatDate, formatDateTime, toDate, type DateInput } from '../lib/date-time';

/*
 * No state, hook or handler, so no 'use client': a server page can render it.
 */

export type DateTimeProps = {
  readonly value: DateInput | null;
  readonly dateOnly?: boolean;
  /** Shows the seconds. `dateOnly` wins over it. */
  readonly seconds?: boolean;
  /** `false` leaves out `UTC` from the text. Use it only below a header or a label that names UTC. */
  readonly zone?: boolean;
  /** Shown for null and for a value that is not a time. Default '—'. */
  readonly fallback?: ReactNode;
  readonly className?: string;
};

export function DateTime({ value, dateOnly = false, seconds = false, zone = true, fallback = '—', className }: DateTimeProps): ReactElement {
  const date = value === null ? null : toDate(value);
  if (date === null) return <>{fallback}</>;

  const full = date.toISOString().replace('.000Z', 'Z');
  const iso = dateOnly ? full.slice(0, 10) : full;
  return (
    <time dateTime={iso} title={iso} className={className}>
      {dateOnly ? formatDate(date) : formatDateTime(date, { seconds, zone })}
    </time>
  );
}
