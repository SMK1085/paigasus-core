// SPDX-License-Identifier: Apache-2.0
//
// The framework of an external agent (SMA-1054): the names and the types of the view. CLIENT-SAFE: no import.
//
// Each value is a hint. The gateway detects it from signals of the agent, or an admin declares it. Nothing
// verifies it. The text of the agent side is plain text only.

/** The ids that an admin can select. A report can also give `unknown`, which is no selection. */
export const KNOWN_FRAMEWORKS = ['helikon', 'strands', 'langgraph', 'langchain'] as const;

export const UNKNOWN_FRAMEWORK = 'unknown';

/** The most characters of a declared name. The host counts code points. */
export const DECLARED_FRAMEWORK_MAX_CHARS = 64;

const NAMES: ReadonlyMap<string, string> = new Map([
  ['helikon', 'Helikon'],
  ['strands', 'Strands'],
  ['langgraph', 'LangGraph'],
  ['langchain', 'LangChain'],
]);

/** The name to show. A custom name, and an id of a newer host, stay as they are. */
export const frameworkName = (id: string): string => NAMES.get(id) ?? id;

/** Is `name` a value that the host can store? The caller removes the spaces at the ends first. */
export const isFrameworkName = (name: string): boolean => name !== '' && [...name].length <= DECLARED_FRAMEWORK_MAX_CHARS && !/\p{Cc}/u.test(name);

/** `not-known`: a newer agent host gave a value that this console does not know. */
export type FrameworkConfidence = 'low' | 'medium' | 'high' | 'not-known';
export type FrameworkSignal = 'probe' | 'card' | 'ag-ui-stream' | 'user-agent' | 'not-known';

/** The framework to show, with its source. */
export type ShownFramework =
  | { readonly kind: 'declared'; readonly name: string }
  /** A newer agent host gave a source that this console does not know. */
  | { readonly kind: 'unmarked'; readonly name: string }
  | { readonly kind: 'detected'; readonly name: string; readonly confidence: FrameworkConfidence | null }
  /** `no-observation`: no report came. `not-identified`: the last report names no framework. */
  | { readonly kind: 'unknown'; readonly why: 'no-observation' | 'not-identified' };

/** A detected value, now or earlier. */
export type PastFramework = {
  readonly framework: string;
  /** Empty when it is not known. */
  readonly version: string;
  readonly confidence: FrameworkConfidence | null;
  readonly first: string | null;
  readonly last: string | null;
};

export type FrameworkEvidenceView = {
  readonly signal: FrameworkSignal;
  /** Text of the agent side, as `value`. */
  readonly rule: string;
  readonly value: string;
  readonly time: string | null;
};

export type DetectedFrameworkView = PastFramework & { readonly evidence: readonly FrameworkEvidenceView[] };

export type FrameworkView = {
  readonly shown: ShownFramework;
  /** The value that an admin declared. Empty when there is none. */
  readonly declared: string;
  /** The last detection result, or `null` before the first report. */
  readonly detected: DetectedFrameworkView | null;
  /** The detected values before `detected`, newest first. */
  readonly history: readonly PastFramework[];
};
