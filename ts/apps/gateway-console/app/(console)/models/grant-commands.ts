// SPDX-License-Identifier: Apache-2.0
//
// The commands of the model grants (SMA-1019 spec § 5.3). Pure and dependency-injected: the actions
// pass in the clients. They take NO mayI: IAM decides, also which grantee a model can have.
//
// A grant that exists, and a grant that is already gone, are a success: IAM answers both with no
// error.
import 'server-only';
import { callIam, prnField, type IamClients } from '@paigasus/console-core';
import { z } from 'zod';
import { modelIdField } from './model-commands';
import type { GrantChangeState } from './view';
import { writeFailed } from './write-failure';

type Models = IamClients['models'];

export const grantForm = z.object({ modelId: modelIdField, granteePrn: prnField });
export type GrantInput = z.infer<typeof grantForm>;

export async function putGrant(deps: { readonly models: Pick<Models, 'putModelGrant'> }, input: GrantInput): Promise<Exclude<GrantChangeState, null>> {
  const put = await callIam(() => deps.models.putModelGrant(input));
  return put.ok ? { ok: true } : writeFailed(put.error);
}

export async function deleteGrant(deps: { readonly models: Pick<Models, 'deleteModelGrant'> }, input: GrantInput): Promise<Exclude<GrantChangeState, null>> {
  const deleted = await callIam(() => deps.models.deleteModelGrant(input));
  return deleted.ok ? { ok: true } : writeFailed(deleted.error);
}
