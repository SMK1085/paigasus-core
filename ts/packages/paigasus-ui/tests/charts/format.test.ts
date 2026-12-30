// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { formatAxisValue, formatValue } from '../../src/charts/format';

describe('the number texts of the charts', () => {
  it.each([
    [0, 'number', '0', '0'],
    [0, 'usd', '$0.00', '$0'],
    [-0, 'number', '0', '0'],
    [1234567, 'number', '1,234,567', '1.23M'],
    [1234567, 'usd', '$1,234,567.00', '$1.23M'],
    [1234.56, 'usd', '$1,234.56', '$1.23K'],
    [2.345, 'number', '2.35', '2.35'],
    [0.004, 'number', '< 0.01', '0.004'],
    [0.004, 'usd', '< $0.01', '$0.004'],
    [-0.004, 'number', '> -0.01', '-0.004'],
    [-0.004, 'usd', '> -$0.01', '-$0.004'],
    [-1200, 'number', '-1,200', '-1.2K'],
    [-1200, 'usd', '-$1,200.00', '-$1.2K'],
    [0.0000001, 'number', '< 0.01', '0.0000001'],
    [999999, 'number', '999,999', '1M'],
    [2.5e9, 'number', '2,500,000,000', '2.5B'],
    [1.5e15, 'number', '1,500,000,000,000,000', '1500T'],
  ] as const)('writes %d (%s)', (value, format, full, axis) => {
    expect(formatValue(value, format)).toBe(full);
    expect(formatAxisValue(value, format)).toBe(axis);
  });

  it('keeps two small amounts different at the axis', () => {
    expect([formatValue(0.00002, 'usd'), formatValue(0.00004, 'usd')]).toEqual(['< $0.01', '< $0.01']);
    expect([formatAxisValue(0.00002, 'usd'), formatAxisValue(0.00004, 'usd')]).toEqual(['$0.00002', '$0.00004']);
  });
});
