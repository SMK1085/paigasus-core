// SPDX-License-Identifier: Apache-2.0
//
// Spec § 10.4 has six rows (R1-R6). This zone's e2e tier adds two more cases that are not in the
// spec's table: R4b, a second capability case that pairs with R4, and R7, the 403 control this
// zone's plan added deliberately. Spec § 10.5 contributes five more (R8-R12): the two-zone tier
// (SMA-512 PR4 task 4). SMA-636 § 7.2 and § 7.3 add nine for the settings pages: R13-R18 (the
// single-zone rows), R19-R20 (the per-request call count) and R21 (the two-zone "Manage in IAM"
// link). Each id must have exactly one Playwright test whose title starts with it. A deleted or
// renamed scenario then fails this vitest suite, which runs in gateway-console-ts:test on every PR
// that touches the app, even when the e2e task does not run. Mirrors
// ts/apps/iam-console/tests/unit/e2e-rows.test.ts.
// SMA-635 § 7.2 adds eight: R22-R28 (the playground project, which runs the real gateway binary) and R29 (the streaming-off composer row, in the single-zone project).
// SMA-676 § 7.3 adds R30 (one identity grants model access to themself, in the playground project).
// SMA-917 adds R31 (restrict the tools of an API key, then inherit all, in the single-zone project).
// SMA-1019 adds eight for the Models tab: R32-R34 (models.spec.ts, single-zone) and R35-R39
// (playground-models.spec.ts, playground).
// SMA-1095 adds four: R40-R41 (the API keys page is a 403 or a 404, forbidden.spec.ts), R42 (the
// organization entries of the side menu, capabilities.spec.ts) and R43 (an old `?sa=` link,
// service-accounts.spec.ts).
// SMA-1111 adds two: R44 (a 404 page inside the shell) and R45 (an unknown URL), forbidden.spec.ts.
// SMA-1138 adds R46 (the data tables hydrate, tables.spec.ts, single-zone).
// SMA-1149 adds R47-R49: the Usage page (usage.spec.ts).
// SMA-1150 adds R50-R52: the Spend page and the Usage tab (usage.spec.ts).
// SMA-1155 adds R53 (ask for usage in the model form, playground-models.spec.ts, playground).
// SMA-1159 adds R54-R60: the usage pages with the real gateway and the real IAM
// (usage-gateway.spec.ts, usage-gateway).
// SMA-1162 adds R61: the Logs page (logs.spec.ts).
// SMA-1163 adds R62: the record page and the logs of a team (logs.spec.ts).
// SMA-1164 adds R63-R69: the Logs pages and the links from Spend with the real gateway and the real
// IAM (usage-gateway-logs.spec.ts, usage-gateway).
// SMA-1174 adds R70-R71: the system calls of the tool policy judge (usage-gateway-system.spec.ts,
// usage-gateway).
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const E2E_DIR = fileURLToPath(new URL('../e2e', import.meta.url));
const ROWS = [
  'R1',
  'R2',
  'R3',
  'R4',
  'R4b',
  'R5',
  'R6',
  'R7',
  'R8',
  'R9',
  'R10',
  'R11',
  'R12',
  'R13',
  'R14',
  'R15',
  'R16',
  'R17',
  'R18',
  'R19',
  'R20',
  'R21',
  'R22',
  'R23',
  'R24',
  'R25',
  'R26',
  'R27',
  'R28',
  'R29',
  'R30',
  'R31',
  'R32',
  'R33',
  'R34',
  'R35',
  'R36',
  'R37',
  'R38',
  'R39',
  'R40',
  'R41',
  'R42',
  'R43',
  'R44',
  'R45',
  'R46',
  'R47',
  'R48',
  'R49',
  'R50',
  'R51',
  'R52',
  'R53',
  'R54',
  'R55',
  'R56',
  'R57',
  'R58',
  'R59',
  'R60',
  'R61',
  'R62',
  'R63',
  'R64',
  'R65',
  'R66',
  'R67',
  'R68',
  'R69',
  'R70',
  'R71',
];

describe('the e2e tier covers every row this zone ships', () => {
  const titles = readdirSync(E2E_DIR)
    .filter((file) => file.endsWith('.spec.ts'))
    .flatMap((file) => [...readFileSync(path.join(E2E_DIR, file), 'utf8').matchAll(/^test\('(R\d+[a-z]?):/gm)].map((match) => match[1]));

  it.each(ROWS)('%s has exactly one test', (row) => {
    expect(titles.filter((title) => title === row)).toHaveLength(1);
  });

  it('has no test for a row this list does not have', () => {
    expect(titles.filter((title) => title === undefined || !ROWS.includes(title))).toEqual([]);
  });
});
