// SPDX-License-Identifier: Apache-2.0
//
// The chart must not render a gateway gRPC address that this console refuses (SMA-1159): the
// refusal is in the runtime configuration, so each page then answers 500. The list is shared with
// charts/paigasus/tests/refusals.sh, which runs the chart rule on the same values.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { grpcUrlProblem } from '../../lib/config';

const LIST = fileURLToPath(new URL('../../../../../charts/paigasus/tests/gateway-grpc-urls.txt', import.meta.url));

const rows = readFileSync(LIST, 'utf8')
  .split('\n')
  .filter((line) => line !== '' && !line.startsWith('#'))
  .map((line) => line.split('\t') as [string, string, string]);

describe('the gateway gRPC address: the chart and the console agree', () => {
  it('has rows of each kind', () => {
    expect(new Set(rows.map(([chart, console_]) => `${chart} ${console_}`))).toEqual(new Set(['ok ok', 'refuse refuse', 'refuse ok']));
  });

  it.each(rows)('chart %s, console %s: "%s"', (chart, console_, value) => {
    // The chart must never accept a value that the console refuses.
    expect([chart, console_]).not.toEqual(['ok', 'refuse']);
    expect(grpcUrlProblem(value) === null ? 'ok' : 'refuse').toBe(console_);
  });
});
