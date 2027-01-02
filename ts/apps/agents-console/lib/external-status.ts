// SPDX-License-Identifier: Apache-2.0
//
// The one status of an external agent (SMA-1047 spec 8). CLIENT-SAFE: no import.
//
// Two facts come from the agent host: the result of the last probe, and what the agent said about the
// credential at the last call. A probe runs often, and the credential result changes only with a call.

export type Reachability = 'not-checked' | 'reachable' | 'not-reachable';
export type CredentialOutcome = 'not-known' | 'accepted' | 'refused';
export type ExternalStatus = 'not-checked' | 'reachable' | 'not-reachable' | 'not-authorized';

/** The reason codes that say that no HTTP answer came. */
const NO_ANSWER: ReadonlySet<string> = new Set(['address-refused', 'dns-failed', 'connect-failed', 'tls-failed', 'timeout']);

/** The first line that applies gives the status. */
export function externalStatusOf(reachability: Reachability, reason: string, credential: CredentialOutcome): ExternalStatus {
  // With no HTTP answer, the refusal of an earlier call must not hide that the agent stopped.
  if (reachability === 'not-reachable' && NO_ANSWER.has(reason)) return 'not-reachable';
  // An agent that protects its health path also answers 401 to the probe. The cause is the credential.
  if (credential === 'refused') return 'not-authorized';
  return reachability;
}
