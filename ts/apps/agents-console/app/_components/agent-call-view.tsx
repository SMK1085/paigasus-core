// SPDX-License-Identifier: Apache-2.0
//
// The markup of the call page (SMA-1069). CLIENT-SAFE and with no state, so the tests render it. Each text
// of the agent is a React text child in a block of its own: no HTML, no Markdown and no link.
//
// The live region says only the state of the run, not each part of the text: a screen reader cannot follow
// a text that grows many times each second. A problem goes into the alert.
import type { ReactElement, ReactNode, Ref } from 'react';
import { Label, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, SectionCard } from '@paigasus/ui';
import { CALL_COPY, runProblemText, runStateText } from './agent-call-copy';
import { isBlocked, shownText, type Part, type Run, type ToolPart } from './agent-call-model';
import { CorrelationReference, SignInAgain } from './error-reference';
import { ISOLATE, Untrusted } from './untrusted';

export type AgentCallViewProps = {
  readonly runs: readonly Run[];
  readonly draft: string;
  readonly running: boolean;
  readonly hydrated: boolean;
  readonly returnTo: string;
  readonly fieldRef?: Ref<HTMLTextAreaElement>;
  readonly onDraft: (text: string) => void;
  readonly onSend: () => void;
  readonly onStop: () => void;
  readonly onNew: () => void;
};

const FIELD_ID = 'agent-call-message';
const HINT_ID = 'agent-call-hint';

function PlainText({ text, code = false, testId }: { readonly text: string; readonly code?: boolean; readonly testId: string }): ReactElement {
  const shown = shownText(text);
  return (
    <>
      <pre style={ISOLATE} data-testid={testId} className={`wrap-anywhere whitespace-pre-wrap ${code ? 'text-xs' : 'font-sans text-sm'}`}>
        {shown.text}
      </pre>
      {shown.cut ? <p className="text-muted-foreground text-xs">{CALL_COPY.shownStart}</p> : null}
    </>
  );
}

function Row({ name, children }: { readonly name: string; readonly children: ReactNode }): ReactElement {
  return (
    <div className="min-w-0">
      <dt className="text-muted-foreground text-xs">{name}</dt>
      <dd className="min-w-0">{children}</dd>
    </div>
  );
}

function ToolCall({ tool, running }: { readonly tool: ToolPart; readonly running: boolean }): ReactElement {
  return (
    <dl className="flex min-w-0 flex-col gap-2 rounded border p-3" data-testid="tool-call">
      <Row name="Tool">
        <span className="wrap-anywhere text-sm font-medium" data-testid="tool-name">
          <Untrusted>{tool.name}</Untrusted>
        </span>
      </Row>
      <Row name="Arguments">
        <PlainText code text={tool.args} testId="tool-args" />
      </Row>
      <Row name="Result">
        {tool.result === null ? <p className="text-muted-foreground text-sm">{running ? CALL_COPY.waiting : CALL_COPY.noResult}</p> : <PlainText code text={tool.result} testId="tool-result" />}
      </Row>
    </dl>
  );
}

function AnswerPart({ part, running }: { readonly part: Part; readonly running: boolean }): ReactElement | null {
  if (part.kind === 'tool') return <ToolCall tool={part} running={running} />;
  return part.text === '' ? null : <PlainText text={part.text} testId="answer-text" />;
}

function RunItem({ run }: { readonly run: Run }): ReactElement {
  const running = run.end === null;
  const problem = run.end === null ? null : runProblemText(run.end);
  const isEmpty = run.parts.every((part) => part.kind === 'text' && part.text === '');
  return (
    <li className="flex min-w-0 flex-col gap-3" data-testid="call-run" data-end={run.end?.kind ?? 'running'}>
      <div className="bg-muted min-w-0 rounded p-3">
        <p className="text-muted-foreground text-xs">You</p>
        <PlainText text={run.question} testId="question-text" />
      </div>
      <div className="flex min-w-0 flex-col gap-2">
        <p className="text-muted-foreground text-xs">Agent</p>
        {run.parts.map((part) => (
          <AnswerPart key={part.key} part={part} running={running} />
        ))}
        {isEmpty && run.end?.kind === 'done' ? <p className="text-muted-foreground text-sm">{CALL_COPY.noText}</p> : null}
        {run.end?.kind === 'stopped' ? <p className="text-muted-foreground text-sm">Stopped</p> : null}
        {problem === null ? null : (
          <p className="text-sm" data-testid="run-problem">
            {problem}
          </p>
        )}
        {run.dropped === null ? null : (
          <p className="text-muted-foreground wrap-anywhere text-xs" data-testid="dropped-fields">
            The gateway did not send these fields to the agent: <Untrusted>{run.dropped}</Untrusted>
          </p>
        )}
      </div>
    </li>
  );
}

/** The problem of the last run, with what the person needs next: the code, the reference and the login link. */
function Problem({ run, returnTo }: { readonly run: Run; readonly returnTo: string }): ReactElement | null {
  const { end } = run;
  const text = end === null ? null : runProblemText(end);
  if (end === null || text === null) return null;
  const refused = end.kind === 'refused' ? end.failure : null;
  return (
    <div className="border-destructive rounded border p-3 text-sm" data-testid="call-problem">
      <p>{text}</p>
      {end.kind === 'failed' && end.code !== null ? (
        <p className="text-muted-foreground mt-2 text-xs">
          Code: <code data-testid="problem-code">{end.code}</code>
        </p>
      ) : null}
      <CorrelationReference id={refused?.correlationId ?? run.correlationId} />
      {refused !== null && (refused.code === 'session-ended' || refused.presentation === 'relogin') ? <SignInAgain returnTo={returnTo} newTab /> : null}
    </div>
  );
}

export function AgentCallView(props: AgentCallViewProps): ReactElement {
  const { runs, draft, running, hydrated, returnTo, fieldRef, onDraft, onSend, onStop, onNew } = props;
  const last = runs.at(-1);
  const blocked = isBlocked(runs);
  return (
    <SectionCard
      title="Conversation"
      description={CALL_COPY.memoryHint}
      data-testid="agent-call"
      actions={
        <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!hydrated || runs.length === 0} onClick={onNew}>
          New conversation
        </button>
      }
    >
      <div className="flex min-w-0 flex-col gap-4">
        {runs.length === 0 ? null : (
          <ol aria-label="Messages" className="flex min-w-0 flex-col gap-6">
            {runs.map((run) => (
              <RunItem key={run.id} run={run} />
            ))}
          </ol>
        )}
        {/* Both regions are always mounted: a screen reader does not read a region that appears with its text. */}
        <p role="status" className="text-muted-foreground text-sm" data-testid="call-state">
          {last === undefined ? '' : runStateText(last.end)}
        </p>
        <div role="alert">{last === undefined ? null : <Problem run={last} returnTo={returnTo} />}</div>
        <form
          aria-label="Message to the agent"
          className="flex min-w-0 flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            onSend();
          }}
        >
          <Label htmlFor={FIELD_ID}>Message</Label>
          <textarea
            id={FIELD_ID}
            ref={fieldRef}
            rows={4}
            className="border-input bg-background text-foreground min-h-24 w-full rounded border p-2 text-sm"
            aria-describedby={HINT_ID}
            value={draft}
            readOnly={blocked}
            onChange={(event) => onDraft(event.target.value)}
          />
          <p id={HINT_ID} className="text-muted-foreground text-xs">
            {CALL_COPY.stopHint}
          </p>
          <div className="flex flex-wrap gap-2">
            <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={!hydrated || running || blocked || draft.trim() === ''}>
              Send
            </button>
            <button type="button" className={SECONDARY_BUTTON_CLASS} disabled={!hydrated || !running} onClick={onStop}>
              Stop
            </button>
          </div>
        </form>
      </div>
    </SectionCard>
  );
}
