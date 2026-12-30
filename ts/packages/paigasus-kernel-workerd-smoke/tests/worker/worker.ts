// SPDX-License-Identifier: Apache-2.0
// The Worker under test (SMA-432). It replays the parity corpora through the public API of
// @paigasus/kernel. Each comparison has a label. A failed one is recorded as `<label>#<row>`, with
// `!throw` after it for an unexpected throw. The two comparisons that expect a thrown error
// (`prn_canonical.error` and `bad_rand_hex`) catch each throw. So a wrong throw there records the
// label without `!throw`.
import { mint, mintUuid7, prnBuild, prnCanonicalize, prnCedarEntityId, prnCedarEntityType, prnParse, sum } from '@paigasus/kernel';
import type { ReplayRequest, ReplayResponse } from './protocol';

interface ParsedRow {
  service: string;
  region: string;
  org: string;
  resource_type: string;
  resource_id: string;
}

function parsesTo(prn: string, row: ParsedRow): boolean {
  const parsed = prnParse(prn);
  return parsed.ok && parsed.service === row.service && parsed.region === row.region && parsed.org === row.org && parsed.resourceType === row.resource_type && parsed.resourceId === row.resource_id;
}

function errorKindOf(prn: string): string {
  const parsed = prnParse(prn);
  return parsed.ok ? '' : parsed.errorKind;
}

function throwsMessage(call: () => unknown, message: string): boolean {
  try {
    call();
  } catch (error) {
    return error instanceof Error && error.message === message;
  }
  return false;
}

function replay(request: ReplayRequest): ReplayResponse {
  const checked: ReplayResponse['checked'] = { sum: 0, uuid7: 0, prn_canonical: 0, prn_cedar: 0, prn_fields: 0, prn_parse: 0, bad_rand_hex: 0 };
  const mismatches: string[] = [];

  function each<K extends keyof ReplayRequest>(name: K, rows: ReplayRequest[K][number][], body: (row: ReplayRequest[K][number], check: (label: string, compare: () => boolean) => void) => void): void {
    rows.forEach((row, index) => {
      body(row, (label, compare) => {
        // A throw that leaves `compare` is a mismatch with its own suffix. A test that expects a wrong
        // value then does not accept that trap or throw. `throwsMessage` catches its own throws.
        try {
          if (!compare()) mismatches.push(`${label}#${index}`);
        } catch {
          mismatches.push(`${label}#${index}!throw`);
        }
      });
      checked[name] += 1;
    });
  }

  each('sum', request.sum, (row, check) => {
    check('sum', () => sum(row.a, row.b) === row.expected);
  });
  each('uuid7', request.uuid7, (row, check) => {
    check('uuid7', () => mintUuid7(row.unix_ms, row.rand_hex) === row.expected_uuid);
  });
  each('prn_canonical', request.prn_canonical, (row, check) => {
    check('prn_canonical.parse', () => errorKindOf(row.input) === row.error_kind);
    if (row.error_kind === '') {
      check('prn_canonical.canonicalize', () => prnCanonicalize(row.input) === row.canonical);
    } else {
      check('prn_canonical.error', () => throwsMessage(() => prnCanonicalize(row.input), row.error_kind));
    }
  });
  each('prn_cedar', request.prn_cedar, (row, check) => {
    check('prn_cedar.type', () => prnCedarEntityType(row.prn) === row.entity_type);
    check('prn_cedar.id', () => prnCedarEntityId(row.prn) === row.entity_id);
  });
  each('prn_fields', request.prn_fields, (row, check) => {
    check('prn_fields.parse', () => parsesTo(row.prn, row));
    check('prn_fields.build', () => prnBuild(row.service, row.region, row.org, row.resource_type, row.resource_id) === row.prn);
  });
  each('prn_parse', request.prn_parse, (row, check) => {
    if (row.error_kind === '') {
      check('prn_parse.ok', () => parsesTo(row.input, row));
    } else {
      check('prn_parse.error', () => errorKindOf(row.input) === row.error_kind);
    }
  });
  each('bad_rand_hex', request.bad_rand_hex, (row, check) => {
    check('bad_rand_hex', () => throwsMessage(() => mintUuid7(0, row.rand_hex), row.error));
  });

  // In the request handler: workerd refuses random values at module scope.
  return { checked, mismatches, mint: mint() };
}

export default {
  async fetch(request: Request): Promise<Response> {
    return Response.json(replay((await request.json()) as ReplayRequest));
  },
};
