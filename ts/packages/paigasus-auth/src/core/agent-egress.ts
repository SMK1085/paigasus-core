// SPDX-License-Identifier: Apache-2.0
//
// The agent marker (SMA-954). Every request that the agent platform sends carries this header.
// Any value counts, the empty value too. A console refuses a marked request, so an agent cannot
// sign in or use a human session. The name must equal the Rust constant in
// `rs/crates/libs/paigasus-egress-core/src/marker.rs`; tests/core/agent-egress.test.ts pins it.
// This module imports nothing, so the edge middleware can import it.

export const AGENT_EGRESS_HEADER = 'paigasus-agent-egress';

/** True when the request carries the agent marker, whatever its value. */
export function isAgentEgress(headers: Headers): boolean {
  return headers.has(AGENT_EGRESS_HEADER);
}
