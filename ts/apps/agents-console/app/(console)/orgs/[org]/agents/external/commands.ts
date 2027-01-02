// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the actions of an external agent (SMA-1041). The input comes from the browser and
// can have any shape, so a zod check comes first. Then only the simple rules of the fields, so that a
// clear mistake makes no call. The host stays the authority, and it decides on access.
//
// PRIVACY. No result and no log line holds the label, the description, the address or the credential:
// callAgents logs the method and the reason only. A zod error can hold the input, so no function here
// returns, throws or logs one.
import 'server-only';
import { z } from 'zod';
import { isUuid, organizationPrn, parseAgentPrn, resultUnknown } from '@paigasus/console-core';
import { AgentEntryPath, ExternalAgentProtocol, type ExternalAgentServiceClient } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { callAgents } from '../../../../../../lib/agents';
import { isFrameworkName } from '../../../../../../lib/external-framework';
import type { ChangeExternalResult, EntryPathName, ExternalAgentFields, ExternalFailure, ExternalField, ExternalRefusal, RegisterExternalResult } from './external-state';

const DESCRIPTION_MAX_CODE_POINTS = 512;
const LABEL = /^[A-Za-z0-9_-]{1,64}$/;
const INT64_MAX = 2n ** 63n - 1n;
/** 1 to 4096 bytes, each one from 0x21 to 0x7E. So a space, a line end and `Bearer abc` are refused. */
const CREDENTIAL = /^[\x21-\x7e]{1,4096}$/;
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
const credentialChange = z.discriminatedUnion('kind', [z.object({ kind: z.literal('set'), value: z.string() }), z.object({ kind: z.literal('remove') })]);
const registerInput = z.object({ orgId: z.string().refine((value) => isUuid(value)), label: z.string(), ...fields, credential: z.string().optional() });
const updateInput = z.object({ agentPrn: AGENT_PRN, version: VERSION, changes: z.object(fields).partial().extend({ credential: credentialChange.optional() }) });
const enabledInput = z.object({ agentPrn: AGENT_PRN, enabled: z.boolean(), version: VERSION.optional() });
const setCredentialInput = z.object({ agentPrn: AGENT_PRN, version: VERSION, credential: z.string() });
const clearCredentialInput = z.object({ agentPrn: AGENT_PRN, version: VERSION });

const frameworkInput = z.object({
  agentPrn: AGENT_PRN,
  version: VERSION,
  change: z.discriminatedUnion('kind', [z.object({ kind: z.literal('set'), name: z.string() }), z.object({ kind: z.literal('clear') })]),
});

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
  ['credential', 'credential'],
  ['framework', 'framework'],
]);

type Client = Pick<
  ExternalAgentServiceClient,
  'registerExternalAgent' | 'updateExternalAgent' | 'setExternalAgentEnabled' | 'archiveExternalAgent' | 'setExternalAgentCredential' | 'clearExternalAgentCredential' | 'setDeclaredFramework'
>;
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
    case ErrorReason.AGENT_CREDENTIAL_DECISION_REQUIRED:
      return failure('credential-decision-required');
    case ErrorReason.AGENT_CREDENTIAL_NOT_CONFIGURED:
      return failure('credential-not-configured');
    case ErrorReason.AGENT_CREDENTIAL_SEALING_FAILED:
      return failure('credential-sealing-failed');
    case ErrorReason.AGENT_CREDENTIAL_CHANGED:
      return failure('credential-changed');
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

/**
 * For the answer to a write that sent a credential. An agent host that is too old ignores the unknown
 * field and gives success, so the answer is the only proof that the host stored the value.
 */
function storedCredential(agent: { readonly credentialSet: boolean } | undefined): { readonly credentialMissing?: true } {
  return agent?.credentialSet === true ? {} : { credentialMissing: true };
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
  // An empty field means "no credential".
  const bearer = parsed.data.credential?.trim() ?? '';
  if (bearer !== '' && !CREDENTIAL.test(bearer)) return invalid('credential');

  // No `enabled`: the host enables a new agent.
  const result = await callAgents('RegisterExternalAgent', () =>
    deps.external.registerExternalAgent({
      orgPrn: organizationPrn(orgId.toLowerCase()),
      label,
      ...values,
      protocol: ExternalAgentProtocol.AG_UI,
      entryPaths: entryPaths.map((name) => ENTRY_PATHS[name]),
      allowSystemMessages,
      ...(bearer === '' ? {} : { credential: { bearer } }),
    }),
  );
  if (!result.ok) return refusalOf(result.error);
  const created = parseAgentPrn(result.value.agent?.agentPrn ?? '');
  // A success with no agent that the page can name: the agent may exist.
  if (created === null) return { kind: 'failure', failure: 'unknown', presentation: 'generic', correlationId: null };
  return { kind: 'registered', agentId: created.agentId.toLowerCase(), ...(bearer === '' ? {} : storedCredential(result.value.agent)) };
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
  const { entryPaths, allowSystemMessages, credential } = changes;
  // The host takes a decision about the credential only together with a URL.
  if (credential !== undefined && values.url === undefined) return invalid('credential');
  const bearer = credential?.kind === 'set' ? credential.value.trim() : null;
  if (bearer !== null && !CREDENTIAL.test(bearer)) return invalid('credential');
  const credentialChange = bearer !== null ? { case: 'newCredential' as const, value: { bearer } } : credential?.kind === 'remove' ? { case: 'removeCredential' as const, value: true } : undefined;

  const result = await callAgents('UpdateExternalAgent', () =>
    deps.external.updateExternalAgent({
      agentPrn,
      version: BigInt(version),
      ...values,
      ...(entryPaths === undefined ? {} : { entryPaths: { paths: entryPaths.map((name) => ENTRY_PATHS[name]) } }),
      ...(allowSystemMessages === undefined ? {} : { allowSystemMessages }),
      ...(credentialChange === undefined ? {} : { credentialChange }),
    }),
  );
  if (!result.ok) return refusalOf(result.error);
  return { kind: 'done', ...(bearer === null ? {} : storedCredential(result.value.agent)) };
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

export async function setExternalCredential(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = setCredentialInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { agentPrn, version } = parsed.data;
  const bearer = parsed.data.credential.trim();
  if (!CREDENTIAL.test(bearer)) return invalid('credential');
  const result = await callAgents('SetExternalAgentCredential', () => deps.external.setExternalAgentCredential({ agentPrn, version: BigInt(version), credential: { bearer } }));
  return result.ok ? { kind: 'done' } : refusalOf(result.error);
}

export async function clearExternalCredential(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = clearCredentialInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { agentPrn, version } = parsed.data;
  const result = await callAgents('ClearExternalAgentCredential', () => deps.external.clearExternalAgentCredential({ agentPrn, version: BigInt(version) }));
  return result.ok ? { kind: 'done' } : refusalOf(result.error);
}

/** Sets or clears the declared framework (SMA-1054). The host decides on ManageExternalAgents. */
export async function setExternalFramework(deps: Deps, input: unknown): Promise<ChangeExternalResult> {
  const parsed = frameworkInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { agentPrn, version, change } = parsed.data;
  // An empty text clears the value at the host, so a "set" never sends one.
  const framework = change.kind === 'set' ? change.name.trim() : '';
  if (change.kind === 'set' && !isFrameworkName(framework)) return invalid('framework');
  const result = await callAgents('SetDeclaredFramework', () => deps.external.setDeclaredFramework({ agentPrn, version: BigInt(version), framework }));
  if (result.ok) return { kind: 'done' };
  const { error } = result;
  if (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented') {
    return { kind: 'failure', failure: 'framework-not-supported', presentation: error.presentation, correlationId: error.correlationId };
  }
  return refusalOf(error);
}
