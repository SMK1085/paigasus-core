// SPDX-License-Identifier: Apache-2.0
//
// The words of the Models tab (SMA-1019 spec § 5.2). CLIENT-SAFE: no import. A later form is a
// client component and uses the same words.

export type NodeKindWord = 'organization' | 'team' | 'project';

export const MODELS_COPY = {
  off: 'Models are not enabled on this IAM. IAM has no gateway public key. An operator must set it. See section 3.1 of the model credentials runbook.',
  denied: (kind: NodeKindWord): string => `You cannot see the models of this ${kind}.`,
  archived: (kind: NodeKindWord): string => `This ${kind} is archived, or a level above it is. IAM refuses changes to its models.`,
  anthropicOnly: 'Agents can use only Anthropic models today.',

  keysTitle: 'Vendor keys',
  keysDenied: 'You cannot see the vendor keys here.',
  noKeys: 'No vendor key here.',
  modelsTitle: 'Models',
  modelsDenied: 'You cannot see the models here.',
  noModels: 'No model here.',
  grantedTitle: (kind: NodeKindWord): string => `Granted to this ${kind}`,
  grantedDenied: (kind: NodeKindWord): string => `You cannot see the grants to this ${kind}.`,
  noGranted: (kind: NodeKindWord): string => `No model is granted to this ${kind}.`,
  availableTitle: (kind: NodeKindWord): string => `Models that this ${kind} can use`,
  availableDenied: (kind: NodeKindWord): string => `You cannot see the models that this ${kind} can use.`,
  noAvailable: (kind: NodeKindWord): string => `This ${kind} can use no model.`,

  active: 'Active',
  disabled: 'Disabled',
  usable: 'Usable',
} as const;
