// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the actions of an external agent (SMA-1041). The input comes from the browser and
// can have any shape, so a zod check comes first. Then only the simple rules of the fields, so that a
// clear mistake makes no call. The host stays the authority, and it decides on access.
//
// PRIVACY. No result and no log line holds the label, the description or the address: callAgents logs the
// method and the reason only.
import 'server-only';
import { z } from 'zod';
import { isUuid, organizationPrn, parseAgentPrn, resultUnknown } from '@paigasus/console-core';
import { AgentEntryPath, ExternalAgentProtocol, type ExternalAgentServiceClient } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { callAgents } from '../../../../../../lib/agents';
import type { ChangeExternalResult, EntryPathName, ExternalAgentFields, ExternalFailure, ExternalField, ExternalRefusal, RegisterExternalResult } from './external-state';

const DESCRIPTION_MAX_CODE_POINTS = 512;
const LABEL = /^[A-Za-z0-9_-]{1,64}$/;
const INT64_MAX = 2n ** 63n - 1n;
/** The version of the contract is an int64. */
const VERSION = z.string().refine((value) => /^[0-9]{1,19}$/.test(value) && BigInt(value) <= INT64_MAX);
const AGENT_PRN = z.string().refine((value) => parseAgentPrn(value) !== null);

const fields = {
  description: z.string(),
  url: z.string(),
  entryPaths: z.array(z.enum(['interactive', 'agent-call', 'inbox'])),
  allowSystemMessages: z.boolean(),
  healthPath: z.string(),
};
const registerInput = z.object({ orgId: z.string().refine((value) => isUuid(value)), label: z.string(), ...fields });
const updateInput = z.object({ agentPrn: AGENT_PRN, version: VERSION, changes: z.object(fields).partial() });
const enabledInput = z.object({ agentPrn: AGENT_PRN, enabled: z.boolean(), version: VERSION.optional() });

const ENTRY_PATHS: Readonly<Record<EntryPathName, AgentEntryPath>> = {
  interactive: AgentEntryPath.INTERACTIVE,
  'agent-call': AgentEntryPath.AGENT_CALL,
  inbox: AgentEntryPath.INBOX,
};

/** The names of `metadata.field` of `invalid-agent-field` that the form has. */
const FIELDS: ReadonlyMap<string, ExternalField> = new Map([
  ['label', 'label'],
  ['description', 'description'],
  ['url', 'url'],
  ['entry_paths', 'entryPaths'],
  ['health_path', 'healthPath'],
]);

type Client = Pick<ExternalAgentServiceClient, 'registerExternalAgent' | 'updateExternalAgent' | 'setExternalAgentEnabled' | 'archiveExternalAgent'>;
type Deps = { readonly external: Client };

const invalid = (field: ExternalField | null): ExternalRefusal => ({ kind: 'invalid', field });

/** The first field that is clearly wrong. An address and a health path have more rules: the host checks them. */
function wrongField(values: { readonly [K in keyof ExternalAgentFields]?: ExternalAgentFields[K] | undefined }): ExternalField | null {
  const { description, url, healthPath } = values;
  if (description !== undefined && ([...description].length > DESCRIPTION_MAX_CODE_POINTS || /\p{Cc}/u.test(description))) return 'description';
  if (url !== undefined && !/^https?:\/\/[^\s?#]+$/i.test(url)) return 'url';
  if (healthPath !== undefined && healthPath !== '' && !healthPath.startsWith('/')) return 'healthPath';
  return null;
}

function refusalOf(error: PaigasusError): ExternalRefusal {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  const failure = (name: ExternalFailure['failure']): ExternalFailure => ({ kind: 'failure', failure: name, presentation: error.presentation, correlationId: error.correlationId });
  switch (error.reason) {
    case ErrorReason.AGENT_NAME_TAKEN:
      return failure('name-taken');
    case ErrorReason.EXTERNAL_AGENT_LIMIT_REACHED:
      return failure('limit-reached');
    case ErrorReason.AGENT_VERSION_MISMATCH:
      return failure('version-mismatch');
    case ErrorReason.AGENT_ARCHIVED:
      return failure('archived');
    case ErrorReason.INVALID_AGENT_FIELD: {
      const field = FIELDS.get(error.metadata['field'] ?? '');
      return field === undefined ? failure('other') : invalid(field);
    }
    default:
      break;
  }
  if (error.presentation === 'forbidden') return failure('forbidden');
  return failure(resultUnknown(error) ? 'unknown' : 'other');
}

export async function registerExternal(deps: Deps, input: unknown): Promise<RegisterExternalResult> {
  const parsed = registerInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { orgId, entryPaths, allowSystemMessages } = parsed.data;
  const label = parsed.data.label.trim();
  const values = { description: parsed.data.description.trim(), url: parsed.data.url.trim(), healthPath: parsed.data.healthPath.trim() };
  if (!LABEL.test(label)) return invalid('label');
  const wrong = wrongField(values);
  if (wrong !== null) return invalid(wrong);

  // No `enabled`: the host enables a new agent.
  const result = await callAgents('RegisterExternalAgent', () =>
    deps.external.registerExternalAgent({
      orgPrn: organizationPrn(orgId.toLowerCase()),
      label,
      ...values,
      protocol: ExternalAgentProtocol.AG_UI,
      entryPaths: entryPaths.map((name) => ENTRY_PATHS[name]),
      allowSystemMessages,
    }),
  );
  if (!result.ok) return refusalOf(result.error);
  const created = parseAgentPrn(result.value.agent?.agentPrn ?? '');
  // A success with no agent that the page can name: the agent may exist.
  if (created === null) return { kind: 'failure', failure: 'unknown', presentation: 'generic', correlationId: null };
  return { kind: 'registered', agentId: created.agentId.toLowerCase() };
}

/** Sends only the fields of `changes`. The host keeps the value of an absent field. */
export async function updateExternal(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = updateInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { agentPrn, version, changes } = parsed.data;
  const values = {
    ...(changes.description === undefined ? {} : { description: changes.description.trim() }),
    ...(changes.url === undefined ? {} : { url: changes.url.trim() }),
    ...(changes.healthPath === undefined ? {} : { healthPath: changes.healthPath.trim() }),
  };
  const wrong = wrongField(values);
  if (wrong !== null) return invalid(wrong);
  const { entryPaths, allowSystemMessages } = changes;

  const result = await callAgents('UpdateExternalAgent', () =>
    deps.external.updateExternalAgent({
      agentPrn,
      version: BigInt(version),
      ...values,
      ...(entryPaths === undefined ? {} : { entryPaths: { paths: entryPaths.map((name) => ENTRY_PATHS[name]) } }),
      ...(allowSystemMessages === undefined ? {} : { allowSystemMessages }),
    }),
  );
  return result.ok ? { kind: 'done' } : refusalOf(result.error);
}

export async function setExternalEnabled(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = enabledInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { agentPrn, enabled, version } = parsed.data;
  const result = await callAgents('SetExternalAgentEnabled', () => deps.external.setExternalAgentEnabled({ agentPrn, enabled, ...(version === undefined ? {} : { version: BigInt(version) }) }));
  return result.ok ? { kind: 'done' } : refusalOf(result.error);
}

export async function archiveExternal(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = AGENT_PRN.safeParse(input);
  if (!parsed.success) return invalid(null);
  const result = await callAgents('ArchiveExternalAgent', () => deps.external.archiveExternalAgent({ agentPrn: parsed.data }));
  return result.ok ? { kind: 'done' } : refusalOf(result.error);
}
