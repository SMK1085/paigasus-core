// SPDX-License-Identifier: Apache-2.0
//
// One GetUsageReport call to a real gateway, with any scope PRN (SMA-1159). The console builds the
// PRN from its URL, so a browser test cannot send each PRN that a client can send. It returns the
// code only: no message of the server.
import { Code, ConnectError, createClient } from '@connectrpc/connect';
import { createGrpcTransport, Http2SessionManager } from '@connectrpc/connect-node';
import { UsageService } from '@paigasus/proto/usage';

export type UsageProbe = { readonly baseUrl: string; readonly caCertPem: string; readonly bearer: string; readonly scopePrn: string; readonly now: Date };

/** The name of the Connect code of the answer, or `Ok`. */
export async function probeUsageReport(probe: UsageProbe): Promise<string> {
  const sessionManager = new Http2SessionManager(probe.baseUrl, undefined, { ca: probe.caCertPem });
  const client = createClient(UsageService, createGrpcTransport({ baseUrl: probe.baseUrl, sessionManager }));
  const seconds = BigInt(Math.floor(probe.now.getTime() / 1000));
  try {
    await client.getUsageReport({ scopePrn: probe.scopePrn, since: { seconds: seconds - 86_400n }, until: { seconds } }, { headers: { authorization: `Bearer ${probe.bearer}` }, timeoutMs: 15_000 });
    return 'Ok';
  } catch (error) {
    return Code[ConnectError.from(error).code];
  } finally {
    sessionManager.abort();
  }
}
