// SPDX-License-Identifier: Apache-2.0
//
// `GET /agents/healthz`: public (proxy.ts lists it), and the target of
// tests/standalone-runtime.test.ts. It answers only the zone and the zone map. It still runs the
// FULL configuration parse, so a server that answers 200 here has a valid environment.
import { connection } from 'next/server';
import { getPublicConfig } from '../../lib/config';

export async function GET(): Promise<Response> {
  await connection();
  const { zone, zones } = getPublicConfig();
  return Response.json({ zone, zones }, { headers: { 'cache-control': 'no-store' } });
}
