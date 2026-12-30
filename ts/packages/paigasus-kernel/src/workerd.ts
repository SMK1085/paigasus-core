// SPDX-License-Identifier: Apache-2.0
import { sum, prnCanonicalize, prnBuild, prnParseFields, mintUuid7, prnCedarEntityType, prnCedarEntityId } from '@paigasus/wasm/workerd-entry.js';
import { randHex10 } from './mint-util';
import { toPrnParseResult, type PrnParseResult } from './prn-parse';

// `prnParseFields` is imported, NOT re-exported: `prnParse` below is its only public form (SMA-673 D2).
export { sum, prnCanonicalize, prnBuild, mintUuid7, prnCedarEntityType, prnCedarEntityId };
export type { PrnParseResult };

// `prnParse` is the one PRN read path: one kernel call returns every field or the error kind.
// SMA-742 removed the six single-field accessors, which parsed the PRN again on each call.

/** Parse a PRN with ONE kernel call. Never throws for any input; a `TypeError` means a glue defect. */
export function prnParse(prn: string): PrnParseResult {
  return toPrnParseResult(prnParseFields(prn));
}

/**
 * Mint a UUIDv7 from the ambient clock + CSPRNG (the injected FFI mint is pure).
 *
 * Call it inside a request handler: `workerd` refuses `crypto.getRandomValues` at module scope
 * (measured, SMA-432 spec §4). In a deployed Worker, `Date.now()` gives the time of the last I/O and
 * does not advance during code execution, so ids from one request can share a millisecond
 * (https://developers.cloudflare.com/workers/reference/security-model/).
 */
export function mint(): string {
  return mintUuid7(Date.now(), randHex10());
}
