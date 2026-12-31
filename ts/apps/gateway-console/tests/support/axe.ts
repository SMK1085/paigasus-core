// SPDX-License-Identifier: Apache-2.0
import axe, { type Result } from 'axe-core';

/*
 * A copy of ts/apps/iam-console/tests/support/axe.ts (SMA-1149). axe-core is used directly, not through
 * vitest-axe, to keep the transitive dependencies small.
 *
 * STATED LIMIT: axe cannot evaluate color-contrast in jsdom, because jsdom does no layout. These
 * assertions cover roles, accessible names, ARIA state and labelling. They do NOT cover contrast.
 */
const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

const DISABLED_RULES = {
  // Fires on each render of a fragment, because a fragment has no landmark. This tier never renders a
  // full page.
  region: { enabled: false },
};

function describeViolations(violations: Result[]): string {
  const body = violations
    .map((v) => {
      const nodes = v.nodes.map((n) => `      ${n.html}`).join('\n');
      return `  [${v.impact ?? 'unknown'}] ${v.id}: ${v.help}\n    ${v.helpUrl}\n${nodes}`;
    })
    .join('\n');
  return `axe found ${String(violations.length)} violation${violations.length === 1 ? '' : 's'}:\n${body}`;
}

/** Assert that the rendered tree has no axe violation. The default target is `document.body`. */
export async function expectNoAxeViolations(target: Element = document.body): Promise<void> {
  const results = await axe.run(target, {
    runOnly: { type: 'tag', values: TAGS },
    rules: DISABLED_RULES,
  });
  if (results.violations.length > 0) {
    throw new Error(describeViolations(results.violations));
  }
}
