// SPDX-License-Identifier: Apache-2.0
//
// The data of the "Grants" panel of a model (SMA-1019 spec § 5.3). It loads when the panel opens,
// not with the page.
//
// THE CHOICES: an organization gives its teams and their projects, a team only its projects. IAM
// lists projects for one team only, so an organization needs one call or more for each team. The
// loader has bounds on the nodes, the calls, the calls at one time and the total time, because Next
// runs the Server Actions of a tab one at a time. Above a bound, or after a failed list call, the
// list is NOT complete, and the result says so. A failed `getTeam` of a team scope is different: the
// list stays complete, and only the team name is missing from the labels. The bounds are for the
// calls of this loader only: the one ListModelGrants call of the panel is not in the counts.
//
// Archived nodes are not choices. A team that is archived has no active project, so its projects are
// not listed.
import 'server-only';
import { callIam, invalidFormInput, parseTenancyPrn, prnField, type IamClients, type IamResult } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { z } from 'zod';
import { mapWithLimit } from '../../../lib/concurrency';
import { modelIdField } from './model-commands';
import type { GranteeChoice, GrantPanelData } from './view';
import { failed } from './write-failure';

export type { GranteeChoice, GrantPanelData } from './view';

export const GRANTEE_NODE_LIMIT = 500;
export const GRANTEE_CALL_LIMIT = 100;
export const GRANTEE_CALLS_IN_FLIGHT = 8;
export const GRANTEE_TIME_LIMIT_MS = 10_000;
/** IAM's Page maximum (application/pagination.rs). */
const GRANTEE_PAGE_SIZE = 200;

type Tenancy = IamClients['tenancy'];
type GranteeTenancy = Pick<Tenancy, 'listTeams' | 'listProjects' | 'getTeam'>;
export type GranteeScope = { readonly kind: 'organization' | 'team'; readonly prn: string };

type Node = { readonly prn: string; readonly name: string; readonly effectiveStatus: NodeStatus };
type Loaded = {
  readonly choices: GranteeChoice[];
  /** The label of each node that the loader read, also of an archived one. */
  readonly labels: ReadonlyMap<string, string>;
  readonly complete: boolean;
};

const isActive = (node: Node): boolean => node.effectiveStatus === NodeStatus.ACTIVE;
const byLabel = (a: GranteeChoice, b: GranteeChoice): number => (a.label < b.label ? -1 : a.label > b.label ? 1 : 0);

/** The teams and projects that a model of the scope can be granted to, and the labels of the nodes. */
async function load(tenancy: GranteeTenancy, scope: GranteeScope): Promise<IamResult<Loaded>> {
  const abort = new AbortController();
  /** It resolves to null when the time is over, also for a call that ignores the signal. */
  const expired = new Promise<null>((resolve) => {
    abort.signal.addEventListener('abort', () => resolve(null));
  });
  const timer = setTimeout(() => abort.abort(), GRANTEE_TIME_LIMIT_MS);
  const options = { signal: abort.signal };
  let calls = 0;
  let nodes = 0;
  let complete = true;

  /** One call inside the bounds, or null when a bound stops it. */
  async function call<T>(fn: () => Promise<T>): Promise<IamResult<T> | null> {
    if (abort.signal.aborted || calls >= GRANTEE_CALL_LIMIT) return null;
    calls += 1;
    const answer = await Promise.race([callIam(fn), expired]);
    return abort.signal.aborted ? null : answer;
  }

  /** Each page of one list, up to the bounds. An error when the FIRST page fails, or the session ends. */
  async function list<T extends Node>(page: (offset: bigint) => Promise<readonly T[]>): Promise<IamResult<T[]>> {
    const rows: T[] = [];
    for (let offset = 0; ; offset += GRANTEE_PAGE_SIZE) {
      const answer = nodes >= GRANTEE_NODE_LIMIT ? null : await call(() => page(BigInt(offset)));
      if (answer === null) break;
      if (!answer.ok) {
        if (offset === 0 || answer.error.presentation === 'relogin') return answer;
        break;
      }
      const kept = answer.value.slice(0, GRANTEE_NODE_LIMIT - nodes);
      nodes += kept.length;
      rows.push(...kept);
      if (kept.length < answer.value.length) break;
      if (answer.value.length < GRANTEE_PAGE_SIZE) return { ok: true, value: rows };
    }
    complete = false;
    return { ok: true, value: rows };
  }

  const projectsOf = (teamPrn: string) => list(async (offset) => (await tenancy.listProjects({ teamPrn, limit: GRANTEE_PAGE_SIZE, offset }, options)).projects);

  const labels = new Map<string, string>();
  const choices: GranteeChoice[] = [];
  const add = (kind: GranteeChoice['kind'], node: Node, label: string): void => {
    if (labels.has(node.prn)) return;
    labels.set(node.prn, label);
    if (isActive(node)) choices.push({ prn: node.prn, kind, label });
  };
  const addProjects = (projects: readonly Node[], teamName: string | null): void => {
    for (const project of projects) add('project', project, teamName === null ? project.name : `${project.name} (team ${teamName})`);
  };

  /** A refused session from a read that otherwise only makes the answer smaller. */
  let ended: Extract<IamResult<never>, { ok: false }> | null = null;

  try {
    if (scope.kind === 'team') {
      // The team is read only for its name. With no name, the labels are the project names.
      const [projects, team] = await Promise.all([projectsOf(scope.prn), call(() => tenancy.getTeam({ prn: scope.prn }, options))]);
      if (team?.ok === false && team.error.presentation === 'relogin') return team;
      if (!projects.ok) return projects;
      addProjects(projects.value, team?.ok === true ? (team.value.team?.name ?? null) : null);
    } else {
      const teams = await list(async (offset) => (await tenancy.listTeams({ orgPrn: scope.prn, limit: GRANTEE_PAGE_SIZE, offset }, options)).teams);
      if (!teams.ok) return teams;
      for (const team of teams.value) add('team', team, team.name);
      await mapWithLimit(teams.value.filter(isActive), GRANTEE_CALLS_IN_FLIGHT, async (team) => {
        const projects = await projectsOf(team.prn);
        if (projects.ok) addProjects(projects.value, team.name);
        else if (projects.error.presentation === 'relogin') ended = projects;
        else complete = false;
      });
    }
  } finally {
    clearTimeout(timer);
  }
  if (ended !== null) return ended;
  choices.sort((a, b) => (a.kind === b.kind ? byLabel(a, b) : a.kind === 'team' ? -1 : 1));
  return { ok: true, value: { choices, labels, complete } };
}

/** The input of the panel. It comes from the browser, so the action checks its shape. */
export const grantPanelInput = z.object({ scopePrn: prnField, modelId: modelIdField });

/**
 * The answer of the panel. A project owns no grants. The grants of the model load, or the answer is
 * an error: an incomplete list of choices must never look like "no grants". When only the nodes do
 * not load, the grants show by their PRNs with `complete: false`, so a person can still revoke. An
 * ended session stays an error, because the person must sign in again.
 */
export async function loadGrantPanel(
  deps: { readonly models: Pick<IamClients['models'], 'listModelGrants'>; readonly tenancy: GranteeTenancy },
  input: z.infer<typeof grantPanelInput>,
): Promise<GrantPanelData> {
  const { scopePrn, modelId } = input;
  const ref = parseTenancyPrn(scopePrn);
  if (ref === null || ref.kind === 'project') return { ok: false, error: invalidFormInput() };
  const [grants, nodes] = await Promise.all([callIam(() => deps.models.listModelGrants({ subject: { case: 'modelId', value: modelId } })), load(deps.tenancy, { kind: ref.kind, prn: scopePrn })]);
  if (!grants.ok) return { ok: false, error: failed(grants.error).error };
  if (!nodes.ok && nodes.error.presentation === 'relogin') return { ok: false, error: failed(nodes.error).error };
  const found: Loaded = nodes.ok ? nodes.value : { choices: [], labels: new Map(), complete: false };
  const granted = grants.value.grants.map((grant): GranteeChoice => ({
    prn: grant.granteePrn,
    // IAM grants only to a team or a project.
    kind: parseTenancyPrn(grant.granteePrn)?.kind === 'team' ? 'team' : 'project',
    label: found.labels.get(grant.granteePrn) ?? grant.granteePrn,
  }));
  return { ok: true, granted, choices: found.choices, complete: found.complete };
}
