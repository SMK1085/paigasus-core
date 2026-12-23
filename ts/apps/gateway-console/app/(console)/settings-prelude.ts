// SPDX-License-Identifier: Apache-2.0
//
// The shared prelude of the pages of a node: the settings pages and the Models pages (SMA-636 spec
// § 4.1, § 4.2; controller F6; SMA-1019). It gives the IAM clients, mayI(), and both services'
// discovery state: IAM (the pages' own gRPC calls) and the gateway (the compact state line, and the
// key test). Each of these pages needs them before its own loader runs. One copy keeps the pages
// from drifting apart by accident.
import 'server-only';
import type { ServiceState } from '@paigasus/discovery/types';
import type { AnsweringMayI, IamClients } from '@paigasus/console-core';
import { currentPrincipal, currentSession, discovery, iamClients, mayI } from '../../lib/console';

export type SettingsPrelude = {
  readonly clients: IamClients;
  readonly may: AnsweringMayI;
  readonly iam: ServiceState;
  readonly gateway: ServiceState;
  /** The PRN of the signed-in principal, from the server session. null when it is not known. */
  readonly callerPrn: string | null;
};

export async function loadSettingsPrelude(): Promise<SettingsPrelude> {
  const [session, clients, may, principal] = await Promise.all([currentSession(), iamClients(), mayI(), currentPrincipal()]);
  const probe = discovery();
  const [iam, gateway] = await Promise.all([probe.getServiceState('iam', session.accessToken), probe.getServiceState('gateway', session.accessToken)]);
  return { clients, may, iam, gateway, callerPrn: principal.ok ? principal.value.prn : null };
}
