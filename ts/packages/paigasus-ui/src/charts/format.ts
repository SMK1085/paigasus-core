// SPDX-License-Identifier: Apache-2.0

/*
 * The number texts of the charts (SMA-1123). The locale is always en-US, so the server and the
 * browser give the same text. React does not report a different text in an SVG.
 */
import type { ChartFormat } from './types';

/** The text of a full value in the tooltip and the table. */
const FULL: Record<ChartFormat, Intl.NumberFormat> = {
  number: new Intl.NumberFormat('en-US', { maximumFractionDigits: 2 }),
  usd: new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 2 }),
};

/** The smallest amount that the full text can show. */
const SMALLEST = 0.01;

/**
 * A value above zero and below 0.01 is "< 0.01", so it never looks like zero. A negative one is
 * "> -0.01".
 */
export function formatValue(value: number, format: ChartFormat): string {
  if (value !== 0 && Math.abs(value) < SMALLEST) return `${value > 0 ? '<' : '>'} ${FULL[format].format(value > 0 ? SMALLEST : -SMALLEST)}`;
  return FULL[format].format(value + 0); // -0 becomes 0
}

// An axis has steps of 1, 2 or 5 times a power of ten. 3 significant digits keep the labels
// different. No grouping, so 1500T has no comma.
const AXIS = new Intl.NumberFormat('en-US', { maximumSignificantDigits: 3, useGrouping: false });

const SUFFIXES = [
  { size: 1e12, suffix: 'T' },
  { size: 1e9, suffix: 'B' },
  { size: 1e6, suffix: 'M' },
  { size: 1e3, suffix: 'K' },
] as const;

/** The short text of a value at the value axis, for example "1.23M" or "$1.2K". */
export function formatAxisValue(value: number, format: ChartFormat): string {
  // Round first, so that 999999 is 1M and not 1000K.
  const rounded = Number(Math.abs(value).toPrecision(3));
  const unit = SUFFIXES.find((entry) => rounded >= entry.size);
  const digits = `${AXIS.format(unit === undefined ? rounded : rounded / unit.size)}${unit?.suffix ?? ''}`;
  return `${value < 0 ? '-' : ''}${format === 'usd' ? '$' : ''}${digits}`;
}
