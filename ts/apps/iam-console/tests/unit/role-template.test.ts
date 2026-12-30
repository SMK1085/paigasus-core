// SPDX-License-Identifier: Apache-2.0
//
// parseRoleTemplate against `template_source` of IAM (SMA-1117). The test reads roles.rs as TEXT, so
// a new form of the template fails here first. roles.rs is an input of the `test` task.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { parseRoleTemplate } from '../../app/(console)/roles/role-template';

// tests/unit -> tests -> iam-console -> apps -> ts -> repo root: five `../`.
const REPO_ROOT = new URL('../../../../../', import.meta.url);
const ROLES_RS = 'rs/crates/libs/paigasus-iam-core/src/authz/roles.rs';

const rust = readFileSync(fileURLToPath(new URL(ROLES_RS, REPO_ROOT)), 'utf8');
/** The three literals of roles.rs that make each template. A change of one fails here first. */
const ALL = /if key == PLATFORM_ADMIN_KEY \{\s*return "([^"]+)"\.to_string\(\);/.exec(rust)?.[1];
const LIST = /format!\("(permit\(principal == \?principal, action in \[\{\}\], [^"]+)", action_refs\(actions\)\)/.exec(rust)?.[1];
const REF = /format!\(r#"([^#]+)"#, a\.as_wire\(\)\)\)\.collect::<Vec<_>>\(\)\.join\("([^"]+)"\)/.exec(rust);

describe('parseRoleTemplate', () => {
  it('parses the two forms that roles.rs makes', () => {
    if (ALL === undefined || LIST === undefined || REF?.[1] === undefined || REF[2] === undefined) throw new Error('template_source has a new form in roles.rs');
    const refs = ['GetTeam', 'RenameTeam'].map((name) => REF[1]!.replace('{}', name)).join(REF[2]);
    expect(parseRoleTemplate(ALL)).toEqual({ kind: 'all' });
    expect(parseRoleTemplate(LIST.replace('{}', refs))).toEqual({ kind: 'list', actions: ['GetTeam', 'RenameTeam'] });
  });

  it.each([
    ['a condition', 'permit(principal == ?principal, action, resource in ?resource) when { true };'],
    ['a forbid', 'forbid(principal == ?principal, action, resource in ?resource);'],
    ['one action with ==', 'permit(principal == ?principal, action == Pgs::Iam::Action::"GetTeam", resource in ?resource);'],
    ['an empty list', 'permit(principal == ?principal, action in [], resource in ?resource);'],
    ['another namespace', 'permit(principal == ?principal, action in [Pgs::Agents::Action::"Run"], resource in ?resource);'],
    ['a second statement', 'permit(principal == ?principal, action, resource in ?resource);\nforbid(principal, action, resource);'],
    ['an empty text', ''],
  ])('gives null for %s', (_label, source) => {
    expect(parseRoleTemplate(source)).toBeNull();
  });
});
