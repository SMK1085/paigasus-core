// SPDX-License-Identifier: Apache-2.0
//
// The loader of the Models tab (SMA-1019 spec § 5.2). One loader serves the three levels. With no
// iam.models, or with a degraded IAM, it makes no ModelService call. Else it reads in parallel:
//
//   - the vendor keys of the scope, ONLY for a person with ManageModels (C10), or, on an archived
//     node, with the restore action of its level (see RESTORE_ACTION). This read fails CLOSED;
//   - the models of the scope;
//   - the grants of the models of the scope (owner_scope_prn), except for a project, which owns none;
//   - the grants to the scope (grantee_prn), except for an organization, which gets none;
//   - the models that the scope can use.
//
// No ModelService list has pages: each answer is the whole list (models.proto has no page field).
//
// Each section fails by itself. For the controls, mayI is cosmetic: it fails open, and IAM decides
// each write. For the key read, IAM is NOT the gate of C10: ListModelCredentials needs only
// ReadModels, which each member has. So that read uses `mayI.answer` and happens only on a clear yes.
// Nothing here writes a log, so no key name, key hint or base URL gets into one.
import 'server-only';
import type { ServiceState } from '@paigasus/discovery/types';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { ModelApiSupport, ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { callIam, type AnsweringMayI, type IamAction, type IamClients, type IamResult } from '@paigasus/console-core';
import { gatewayView } from '../../_components/gateway-state';
import {
  notUsableReason,
  ownNotUsableReason,
  type ApiSupportName,
  type AvailableName,
  type AvailableRow,
  type GrantedRow,
  type KeyRow,
  type ModelRowView,
  type ModelScope,
  type ModelsView,
  type ProviderName,
  type Section,
} from './view';

/** The IAM capability of the whole tab. */
export const MODELS_CAPABILITY = 'iam.models';

type Models = IamClients['models'];

/**
 * On an archived node IAM's `forbid-archived-writes` answers false to ManageModels for each person,
 * but ListModelCredentials needs only ReadModels. The restore actions are exempt from that policy,
 * and the admin role of each level holds the restore action of its level. So on an archived node this
 * action shows who administers it. It is a PROXY for "can manage models": a custom policy can
 * separate the two permissions. It decides only which list to read, never which control to show.
 */
const RESTORE_ACTION: Readonly<Record<ModelScope['kind'], IamAction>> = { organization: 'RestoreOrganization', team: 'RestoreTeam', project: 'RestoreProject' };

export type ModelsDeps = {
  readonly models: Pick<Models, 'listModelCredentials' | 'listModels' | 'listModelGrants' | 'listAvailableModels'>;
  readonly mayI: AnsweringMayI;
  readonly iam: ServiceState;
  readonly gateway: ServiceState;
  /** The names of the nodes that the page knows, by PRN. They name the owner of a model. */
  readonly ownerNames: Readonly<Record<string, string>>;
};

function providerName(provider: ModelProvider): ProviderName {
  if (provider === ModelProvider.ANTHROPIC) return 'anthropic';
  if (provider === ModelProvider.OPENAI) return 'openai';
  if (provider === ModelProvider.OPENAI_COMPATIBLE) return 'openai-compatible';
  return 'unknown';
}

/**
 * UNSPECIFIED is "no value stored", and each reader applies the rule of its own provider: an
 * OpenAI-family model supports both (an older IAM sends it), and another model has none. null also
 * for a value that this build does not know.
 */
export function apiSupportName(value: ModelApiSupport, provider: ProviderName | null): ApiSupportName | null {
  if (value === ModelApiSupport.CHAT_COMPLETIONS) return 'chat_completions';
  if (value === ModelApiSupport.RESPONSES) return 'responses';
  if (value === ModelApiSupport.BOTH) return 'both';
  if (value === ModelApiSupport.UNSPECIFIED && (provider === 'openai' || provider === 'openai-compatible')) return 'both';
  return null;
}

/** True for a value that a newer IAM holds and that this build does not know (SMA-996). */
function unknownApiSupport(value: ModelApiSupport): boolean {
  return value !== ModelApiSupport.UNSPECIFIED && value !== ModelApiSupport.CHAT_COMPLETIONS && value !== ModelApiSupport.RESPONSES && value !== ModelApiSupport.BOTH;
}

function ownerLabel(ownerPrn: string, scope: ModelScope, names: Readonly<Record<string, string>>): string {
  if (ownerPrn === scope.prn) return 'own';
  const name = names[ownerPrn];
  if (name !== undefined) return `from ${name}`;
  if (ownerPrn.includes(':organization/')) return 'from the organization';
  return ownerPrn.includes(':team/') ? 'from a team' : 'from another level';
}

const denied = (error: PaigasusError): boolean => error.presentation === 'forbidden';

function section<T, R>(result: IamResult<T>, rows: (value: T) => readonly R[]): Section<R> {
  if (result.ok) return { kind: 'ok', rows: rows(result.value) };
  return denied(result.error) ? { kind: 'denied' } : { kind: 'error', error: result.error };
}

/**
 * May the person read the vendor keys of the scope? null: IAM gave no answer. The keys are read
 * only for true. It shares the ManageModels question with the controls, so IAM gets it once. The
 * organization page asks the same question for its stat card (SMA-1095).
 */
export async function mayReadVendorKeys(mayI: ModelsDeps['mayI'], scope: Pick<ModelScope, 'kind' | 'prn' | 'archived'>): Promise<boolean | null> {
  const may = await mayI.answer('ManageModels', scope.prn);
  if (may === false && scope.archived) return mayI.answer(RESTORE_ACTION[scope.kind], scope.prn);
  return may;
}

export async function loadModels(deps: ModelsDeps, scope: ModelScope): Promise<ModelsView> {
  // A degraded IAM may still carry the capabilities of its last good probe. It is not "off".
  if (deps.iam.state !== 'available') return { kind: 'degraded' };
  if (!deps.iam.capabilities.includes(MODELS_CAPABILITY)) return { kind: 'off' };

  const { models: client } = deps;
  const scopePrn = scope.prn;
  const isOrganization = scope.kind === 'organization';
  const isProject = scope.kind === 'project';

  const mayManage = deps.mayI('ManageModels', scopePrn);
  // The same question as mayManage, with no second IAM call. null (no answer) reads no key.
  const mayReadKeys = mayReadVendorKeys(deps.mayI, scope);
  const [manages, grants, keyList, modelList, ownGrants, granted, available] = await Promise.all([
    mayManage,
    isProject || !scope.writable ? Promise.resolve(false) : deps.mayI('ManageModelGrants', scopePrn),
    mayReadKeys.then((may) => (may === true ? callIam(() => client.listModelCredentials({ scopePrn })) : null)),
    callIam(() => client.listModels({ scopePrn })),
    isProject ? Promise.resolve(null) : callIam(() => client.listModelGrants({ subject: { case: 'ownerScopePrn', value: scopePrn } })),
    isOrganization ? Promise.resolve(null) : callIam(() => client.listModelGrants({ subject: { case: 'granteePrn', value: scopePrn } })),
    callIam(() => client.listAvailableModels({ scopePrn })),
  ]);

  const availableNames: readonly AvailableName[] | null = available.ok ? available.value.models : null;
  const credentials = keyList?.ok === true ? keyList.value.credentials : [];
  const ownModels = modelList.ok ? modelList.value.models : [];
  const ownNames = modelList.ok && !scope.archived ? new Set(ownModels.map((model) => model.name)) : null;

  const keys =
    keyList === null
      ? null
      : section(keyList, (value) =>
          value.credentials.map((key): KeyRow => ({
            id: key.id,
            name: key.name,
            provider: providerName(key.provider),
            baseUrl: key.baseUrl ?? null,
            hint: key.secretHint,
            active: key.state === ModelState.ACTIVE,
            generation: String(key.generation),
            usedBy: ownModels.filter((model) => model.credentialId === key.id).map((model) => model.name),
          })),
        );

  const modelSection = section(modelList, (value) =>
    value.models.map((model): ModelRowView => {
      const key = credentials.find((entry) => entry.id === model.credentialId);
      // A Model message has no provider. The key has one, and so has the available entry of the model.
      const usable = available.ok ? available.value.models.find((entry) => entry.name === model.name && entry.ownerScopePrn === scopePrn) : undefined;
      const wireProvider = key?.provider ?? usable?.provider;
      const provider = wireProvider === undefined ? null : providerName(wireProvider);
      return {
        id: model.id,
        name: model.name,
        provider,
        vendorModel: model.vendorModel,
        keyId: model.credentialId,
        keyName: key?.name ?? null,
        active: model.state === ModelState.ACTIVE,
        notUsable: ownNotUsableReason(
          { name: model.name, ownerScopePrn: scopePrn, disabled: model.state === ModelState.DISABLED },
          key === undefined ? null : { name: key.name, disabled: key.state === ModelState.DISABLED },
          availableNames,
        ),
        maxOutputTokens: model.maxOutputTokens,
        contextWindowTokens: model.contextWindowTokens,
        prices: {
          input: model.prices?.input ?? null,
          output: model.prices?.output ?? null,
          cacheRead: model.prices?.cacheRead ?? null,
          cacheWrite: model.prices?.cacheWrite ?? null,
        },
        grantCount: ownGrants?.ok === true ? ownGrants.value.grants.filter((grant) => grant.modelId === model.id).length : null,
        apiSupport: apiSupportName(model.apiSupport, provider),
        ...(unknownApiSupport(model.apiSupport) && { apiSupportUnknown: true as const }),
        askStreamUsage: model.askStreamUsage,
      };
    }),
  );

  const grantedSection =
    granted === null
      ? null
      : section(granted, (value) =>
          value.grants
            .map((grant): GrantedRow => {
              const model = value.models.find((entry) => entry.id === grant.modelId);
              // An old IAM sends no `models` list, and a model can go away between the reads of IAM.
              if (model === undefined) return { modelId: grant.modelId, name: grant.modelId, provider: null, ownerLabel: '', notUsable: null, statusKnown: false };
              const reason = notUsableReason(
                { name: model.name, ownerScopePrn: model.ownerScopePrn, disabled: model.state === ModelState.DISABLED, keyDisabled: model.credentialState === ModelState.DISABLED },
                availableNames,
                ownNames,
              );
              return {
                modelId: grant.modelId,
                name: model.name,
                provider: providerName(model.provider),
                ownerLabel: ownerLabel(model.ownerScopePrn, scope, deps.ownerNames),
                notUsable: reason,
                statusKnown: reason !== null || availableNames !== null,
              };
            })
            .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0)),
        );

  const availableSection = section(available, (value) =>
    value.models.map((model): AvailableRow => ({
      name: model.name,
      provider: providerName(model.provider),
      ownerLabel: ownerLabel(model.ownerScopePrn, scope, deps.ownerNames),
      maxOutputTokens: model.maxOutputTokens,
      contextWindowTokens: model.contextWindowTokens,
    })),
  );

  const shown = [keys, modelSection, grantedSection, availableSection].filter((entry) => entry !== null);
  if (shown.every((entry) => entry.kind === 'denied')) return { kind: 'denied' };

  const canManage = scope.writable && manages;
  return {
    kind: 'ok',
    canManage,
    canGrant: scope.writable && !isProject && grants,
    testable: canManage && gatewayView(deps.gateway).credentialTest,
    keys,
    models: modelSection,
    granted: grantedSection,
    available: availableSection,
  };
}
