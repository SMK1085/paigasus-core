// SPDX-License-Identifier: Apache-2.0
//
// Usage calls to a real gateway, with any scope PRN and any record id (SMA-1159, SMA-1164). The
// console builds them from its URL, so a browser test cannot send each value that a client can send.
// A refused call gives its code and reason only: no message of the server.
import { Code, ConnectError, createClient, type Client } from '@connectrpc/connect';
import { createGrpcTransport, Http2SessionManager } from '@connectrpc/connect-node';
import { ErrorInfoSchema } from '@paigasus/proto';
import { UsageCalls, UsageService } from '@paigasus/proto/usage';

export type UsageProbe = { readonly baseUrl: string; readonly caCertPem: string; readonly bearer: string; readonly scopePrn: string; readonly now: Date };

async function withClient<T>(probe: UsageProbe, run: (client: Client<typeof UsageService>, options: { headers: Record<string, string>; timeoutMs: number }) => Promise<T>): Promise<T> {
  const sessionManager = new Http2SessionManager(probe.baseUrl, undefined, { ca: probe.caCertPem });
  const client = createClient(UsageService, createGrpcTransport({ baseUrl: probe.baseUrl, sessionManager }));
  try {
    return await run(client, { headers: { authorization: `Bearer ${probe.bearer}` }, timeoutMs: 15_000 });
  } finally {
    sessionManager.abort();
  }
}

const seconds = (date: Date): bigint => BigInt(Math.floor(date.getTime() / 1000));

/** The name of the Connect code of the answer, or `Ok`. */
export async function probeUsageReport(probe: UsageProbe): Promise<string> {
  return withClient(probe, async (client, options) => {
    try {
      await client.getUsageReport({ scopePrn: probe.scopePrn, since: { seconds: seconds(probe.now) - 86_400n }, until: { seconds: seconds(probe.now) } }, options);
      return 'Ok';
    } catch (error) {
      return Code[ConnectError.from(error).code];
    }
  });
}

/** One GetUsageRecord call. `reason` is the reason of the gateway, or null. */
export async function probeUsageRecord(probe: UsageProbe & { readonly id: string }): Promise<{ readonly code: string; readonly reason: string | null }> {
  return withClient(probe, async (client, options) => {
    try {
      await client.getUsageRecord({ scopePrn: probe.scopePrn, id: probe.id }, options);
      return { code: 'Ok', reason: null };
    } catch (error) {
      const failure = ConnectError.from(error);
      return { code: Code[failure.code], reason: failure.findDetails(ErrorInfoSchema)[0]?.reason ?? null };
    }
  });
}

/**
 * One page of the calls of `since` to `until`, newest first, with the filter that the console sends
 * for a list with no other filter. So the token fits a link of the console for the same range. The
 * calls are the user calls, or the system calls with `system: true` (SMA-1174).
 */
export async function probeRecordPage(
  probe: UsageProbe & { readonly since: Date; readonly until: Date; readonly model?: string; readonly pageSize?: number; readonly system?: boolean },
): Promise<{ readonly nextPageToken: string; readonly ids: readonly string[] }> {
  return withClient(probe, async (client, options) => {
    const answer = await client.listUsageRecords(
      {
        scopePrn: probe.scopePrn,
        since: { seconds: seconds(probe.since) },
        until: { seconds: seconds(probe.until) },
        filter: { calls: probe.system === true ? UsageCalls.SYSTEM : UsageCalls.USER, modelName: probe.model ?? '' },
        pageSize: probe.pageSize ?? 1,
      },
      options,
    );
    return { nextPageToken: answer.nextPageToken, ids: answer.records.map((record) => record.id) };
  });
}
