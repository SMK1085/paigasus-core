// SPDX-License-Identifier: Apache-2.0
// Types only. The test (Node) and the Worker (workerd) share this wire form.

/** The six parity corpora, one key for each file in paigasus-kernel-parity/vectors. */
export interface Corpora {
  sum: { a: number; b: number; expected: number }[];
  uuid7: { unix_ms: number; rand_hex: string; expected_uuid: string }[];
  prn_canonical: { input: string; error_kind: string; canonical: string | null }[];
  prn_cedar: { prn: string; entity_type: string; entity_id: string }[];
  prn_fields: { prn: string; service: string; region: string; org: string; resource_type: string; resource_id: string }[];
  prn_parse: { input: string; error_kind: string; service: string; region: string; org: string; resource_type: string; resource_id: string }[];
}

export interface ReplayRequest extends Corpora {
  bad_rand_hex: { rand_hex: string; error: string }[];
}

export interface ReplayResponse {
  /** The number of rows that the Worker compared, for each corpus. */
  checked: Record<keyof ReplayRequest, number>;
  /**
   * One `<label>#<row index>` for each comparison that failed. An unexpected throw adds `!throw`.
   * The two comparisons that expect a thrown error (`prn_canonical.error` and `bad_rand_hex`)
   * catch each throw, so they never add it.
   */
  mismatches: string[];
  mint: string;
}
