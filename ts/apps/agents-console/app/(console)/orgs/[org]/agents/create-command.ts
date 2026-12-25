// SPDX-License-Identifier: Apache-2.0
//
// The command behind createAgentAction (SMA-1001). The input comes from the browser and can have any
// shape, so a zod check comes first. Then only the simple rules of the fields, so that a clear mistake
// makes no call. The host stays the authority.
//
// PRIVACY. No result and no log line holds the name, the instructions or a domain: callAgents logs the
// method and the reason only.
import 'server-only';
import { z } from 'zod';
import { isUuid, organizationPrn, parseAgentPrn, resultUnknown } from '@paigasus/console-core';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import type { AgentServiceClient } from '@paigasus/sdk/agents';
import { callAgents } from '../../../../../lib/agents';
import type { AgentField, CreateAgentResult, SetupFailure } from './setup-state';

/** The limits of the host (`check_text_fields` and `check_egress`). */
const NAME_MAX_CODE_POINTS = 64;
const INSTRUCTIONS_MAX_BYTES = 32_768;
const EGRESS_DOMAINS_MAX = 64;

const createInput = z.object({
  orgId: z.string().refine((value) => isUuid(value)),
  name: z.string(),
  model: z.string(),
  instructions: z.string(),
  tools: z.array(z.string()),
  egressText: z.string(),
});

/** The names of `metadata.field` of `invalid-agent-field` that the form has. */
const FIELDS: ReadonlyMap<string, AgentField> = new Map([
  ['name', 'name'],
  ['model', 'model'],
  ['instructions', 'instructions'],
  ['tools', 'tools'],
  ['egress_domains', 'egressDomains'],
]);

/**
 * The fields that the form does not have, and that the host checks against the limits of the model. A
 * person can lower those limits in IAM while the page is open, so the options of the page are then old.
 */
const MODEL_LIMIT_FIELDS: ReadonlySet<string> = new Set(['compact_at_tokens', 'summary_max_tokens', 'overhead_budget_tokens']);

const invalid = (field: AgentField | null): CreateAgentResult => ({ kind: 'invalid', field });

/**
 * One domain on each line. Only an exact repeat goes away. The host accepts lower case only, with no
 * final dot, so two other spellings of one domain cannot both pass, and the host names the field.
 */
function domainsOf(text: string): string[] {
  const lines = text.split(/\r?\n/).map((line) => line.trim());
  return [...new Set(lines.filter((line) => line !== ''))];
}

function resultOf(error: PaigasusError): CreateAgentResult {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  const failure = (name: SetupFailure['failure']): SetupFailure => ({ kind: 'failure', failure: name, presentation: error.presentation, correlationId: error.correlationId });
  switch (error.reason) {
    case ErrorReason.AGENT_NAME_TAKEN:
      return failure('name-taken');
    case ErrorReason.UNKNOWN_MODEL:
    case ErrorReason.MODEL_PROVIDER_UNSUPPORTED:
    case ErrorReason.UNKNOWN_TOOL:
    case ErrorReason.SANDBOX_NOT_CONFIGURED:
      return failure('options-changed');
    case ErrorReason.MODEL_API_UNSUPPORTED:
      return failure('model-api-unsupported');
    case ErrorReason.GATEWAY_ORG_TAKEN:
      return failure('gateway-org-taken');
    case ErrorReason.INVALID_AGENT_FIELD: {
      const name = error.metadata['field'] ?? '';
      if (MODEL_LIMIT_FIELDS.has(name)) return failure('options-changed');
      const field = FIELDS.get(name);
      return field === undefined ? failure('other') : invalid(field);
    }
    default:
      break;
  }
  if (error.presentation === 'forbidden') return failure('forbidden');
  return failure(resultUnknown(error) ? 'unknown' : 'other');
}

export async function createAgent(deps: { readonly agent: Pick<AgentServiceClient, 'createAgent'> }, input: unknown): Promise<CreateAgentResult> {
  const parsed = createInput.safeParse(input);
  if (!parsed.success) return invalid(null);
  const { orgId, model, instructions, tools, egressText } = parsed.data;
  const name = parsed.data.name.trim();
  const nameLength = [...name].length;
  if (nameLength < 1 || nameLength > NAME_MAX_CODE_POINTS || /\p{Cc}/u.test(name)) return invalid('name');
  const bytes = new TextEncoder().encode(instructions).length;
  if (bytes < 1 || bytes > INSTRUCTIONS_MAX_BYTES) return invalid('instructions');
  // As the host: a tool that makes a timer needs the tools that list and cancel timers.
  const makesTimers = tools.includes('schedule_follow_up') || tools.includes('create_schedule');
  if (makesTimers && !(tools.includes('list_timers') && tools.includes('cancel_timer'))) return invalid('tools');
  const domains = domainsOf(egressText);
  if (domains.length > EGRESS_DOMAINS_MAX) return invalid('egressDomains');

  // No `context`: the host defaults apply.
  const result = await callAgents('CreateAgent', () =>
    deps.agent.createAgent({
      orgPrn: organizationPrn(orgId.toLowerCase()),
      name,
      model,
      instructions,
      tools,
      ...(domains.length === 0 ? {} : { egressDomains: { domains } }),
    }),
  );
  if (!result.ok) return resultOf(result.error);
  const created = parseAgentPrn(result.value.agent?.agentPrn ?? '');
  // A success with no agent that the page can name: the agent may exist.
  if (created === null) return { kind: 'failure', failure: 'unknown', presentation: 'generic', correlationId: null };
  return { kind: 'created', agentId: created.agentId.toLowerCase() };
}
