// SPDX-License-Identifier: Apache-2.0
//
// The SMA-511 spec (§ 9.4) has thirteen rows, R1–R13. The SMA-630 spec
// (docs/superpowers/specs/2026-09-17-sma-630-tenancy-lifecycle-design.md, § 9.3) adds three, R14–R16.
// The SMA-629 spec (docs/superpowers/specs/2026-09-19-sma-629-dead-letters-capability-design.md,
// § 7.4) adds three, R17–R19. The SMA-661 spec
// (docs/superpowers/specs/2026-09-21-sma-661-dead-letters-bulk-replay-design.md, § 7.5) adds one,
// R20. The SMA-931 spec
// (docs/superpowers/specs/2026-12-12-iam-console-node-pages-members-design.md, § 7.7) adds one, R21. The SMA-930 spec (docs/superpowers/specs/2026-12-19-sma-930-invite-user-design.md, § 11) adds one, R23. The SMA-917 spec § 6 adds one,
// R22. The SMA-1097 plan (docs/superpowers/plans/2026-12-28-sma-1097-iam-console-tabs-cards.md, Task 9)
// adds one, R24. The SMA-1111 plan (docs/superpowers/plans/2026-12-29-sma-1111-error-views-shared-components.md,
// Task 5) adds two, R25 and R26. The SMA-1117 plan
// (docs/superpowers/plans/2026-12-29-sma-1117-iam-console-roles-pages.md, Task 6) adds three, R27–R29.
// The SMA-1118 plan (docs/superpowers/plans/2026-12-29-sma-1118-iam-console-user-detail.md, Task 5)
// adds two, R30 and R31. The SMA-1137 plan
// (docs/superpowers/plans/2026-12-30-sma-1137-iam-console-data-table.md, Task 9) adds one, R32.
// The SMA-1119 plan (docs/superpowers/plans/2026-12-29-sma-1119-iam-console-policies-read-only.md,
// Task 4) adds two, R33 and R34.
// Each row must have exactly one Playwright test whose title starts with its row id. A deleted
// or renamed scenario then fails this vitest suite, which runs in iam-console-ts:test on every PR
// that touches the app, even when the e2e task does not run.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const E2E_DIR = fileURLToPath(new URL('../e2e', import.meta.url));
const ROWS = Array.from({ length: 34 }, (_, index) => `R${String(index + 1)}`);

describe('the e2e tier covers every row of SMA-511 § 9.4, SMA-630 § 9.3, SMA-629 § 7.4, SMA-661 § 7.5 SMA-931 § 7.7, SMA-917 § 6 SMA-930 § 11 SMA-1097 R24, SMA-1111 R25-R26 SMA-1117 R27-R29 SMA-1118 R30-R31, SMA-1137 R32 and SMA-1119 R33-R34', () => {
  const titles = readdirSync(E2E_DIR)
    .filter((file) => file.endsWith('.spec.ts'))
    .flatMap((file) => [...readFileSync(path.join(E2E_DIR, file), 'utf8').matchAll(/^test\('(R\d+):/gm)].map((match) => match[1]));

  it.each(ROWS)('%s has exactly one test', (row) => {
    expect(titles.filter((title) => title === row)).toHaveLength(1);
  });

  it('has no test for a row the spec does not have', () => {
    expect(titles.filter((title) => title === undefined || !ROWS.includes(title))).toEqual([]);
  });
});
