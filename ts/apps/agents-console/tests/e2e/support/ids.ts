// SPDX-License-Identifier: Apache-2.0
//
// The literal ids of the e2e world. PRNs are literal strings: the PRN helpers of @paigasus/console-core
// import server-only, which throws under Playwright. world.ts re-exports these, so a spec imports them from there.
export const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
export const ORG_ID = '0190a100-0000-7000-8000-0000000000e1';
export const ORG_PRN = `prn:pgs:iam:::organization/${ORG_ID}`;
/** The service principal of the inbox. */
export const INBOX_PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a9';

export const agentId = (index: number): string => `0190a1f0-0000-7000-8000-${String(index).padStart(12, '0')}`;
export const agentPrn = (id: string): string => `prn:pgs:agents::${ORG_ID}:agent/${id}`;
