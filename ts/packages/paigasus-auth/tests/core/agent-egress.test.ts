// SPDX-License-Identifier: Apache-2.0
//
// The agent marker (SMA-954). The TS header name must equal the Rust constant. This test reads the
// Rust file as TEXT; moon.yml lists marker.rs as an input of the `test` task, so a Rust edit
// selects this test. The pattern is line-anchored on the `pub const` declaration.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { AGENT_EGRESS_HEADER, isAgentEgress } from '../../src/core/agent-egress.js';

// tests/core -> tests -> paigasus-auth -> packages -> ts -> repo root: five `../`.
const REPO_ROOT = new URL('../../../../../', import.meta.url);
const MARKER_RS = 'rs/crates/libs/paigasus-egress-core/src/marker.rs';
const DECLARATION = /^pub const AGENT_EGRESS_HEADER: &str = "([a-z-]+)";$/gm;

describe('the agent marker', () => {
  it('the TS marker name equals the Rust constant', () => {
    const matches = [...readFileSync(fileURLToPath(new URL(MARKER_RS, REPO_ROOT)), 'utf8').matchAll(DECLARATION)];
    expect(matches).toHaveLength(1);
    expect(matches[0]?.[1]).toBe(AGENT_EGRESS_HEADER);
  });

  it('the empty value counts as marked', () => {
    expect(isAgentEgress(new Headers({ 'paigasus-agent-egress': '' }))).toBe(true);
    expect(isAgentEgress(new Headers({ 'paigasus-agent-egress': '1' }))).toBe(true);
    expect(isAgentEgress(new Headers())).toBe(false);
  });
});
