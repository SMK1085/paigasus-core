// SPDX-License-Identifier: Apache-2.0
//
// The recorded AG-UI streams of SMA-1065 (docs/spikes/sma-1065/fixtures), read from their one place. A
// `stream.sse` is the exact answer of the agent. For the interrupt cases the spike kept only the frames
// (`frames.ndjson`), so the bytes are the frames with a blank line after each one.
import { readFileSync } from 'node:fs';

const ROOT = new URL('../../../../../docs/spikes/sma-1065/fixtures/', import.meta.url);

export const RECORDS = {
  helikon: 'helikon/c1-plain-fa3d416e4cfc5e6a',
  helikonTool: 'helikon/check5-11695c818fd12136',
  helikonError: 'helikon/rec-model-error-0d081a038fd16950',
  helikonDenied: 'helikon/sig-approval-32b293e2d43847b0',
  strands: 'strands-s1/c1-plain-0a3f0b2b638e2b7d',
  strandsTool: 'strands-s1/check5-cc57bff522aea62e',
  strandsError: 'strands-s1/rec-model-error-75485f7349ef7b34',
  strandsInterrupt: 'strands-s1/sig-approval-6fca0516329926e7',
  langgraph: 'langgraph-l3/c1-plain-790413c1c3b92b2c',
  langgraphLong: 'langgraph-l1/check5-b83b0b1432105dc1',
  langgraphError: 'langgraph-l3/rec-model-error-3092f955678094f2',
  langgraphInterrupt: 'langgraph-l3/sig-approval-254b1fea9e6dd057',
} as const;
export type RecordName = keyof typeof RECORDS;

export function recordedStream(name: RecordName): Uint8Array {
  const dir = new URL(`${RECORDS[name]}/`, ROOT);
  if (!name.endsWith('Interrupt') && !name.endsWith('Denied')) return new Uint8Array(readFileSync(new URL('stream.sse', dir)));
  const frames = readFileSync(new URL('frames.ndjson', dir), 'utf8')
    .split('\n')
    .filter((line) => line !== '')
    .map((line) => (JSON.parse(line) as { text: string }).text);
  return new TextEncoder().encode(frames.map((text) => `${text}\n\n`).join(''));
}
