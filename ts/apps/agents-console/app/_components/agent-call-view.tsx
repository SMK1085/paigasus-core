// SPDX-License-Identifier: Apache-2.0
//
// The markup of the call page (SMA-1069). CLIENT-SAFE and with no state, so the tests render it. Each text
// of the agent is a React text child in a block of its own: no HTML, no Markdown and no link.
//
// An agent can write "You", "Approved" or a text of the console into its answer. So each text of the agent is
// in a frame with a side line (`AgentFrame`), and each text of the console in a message is outside it, with a
// badge (`ConsoleNote`). A plain text cannot make either one.
//
// The live region says only the state of the run, not each part of the text: a screen reader cannot follow
// a text that grows many times each second. A problem goes into the alert.
import type { ReactElement, ReactNode, Ref } from 'react';
import { Badge, Button, Label, SectionCard, SubmitButton } from '@paigasus/ui';
import { CALL_COPY, runProblemText, runStateText } from './agent-call-copy';
import { isBlocked, isLeftOut, shownText, type Part, type Run, type ToolPart } from './agent-call-model';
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
  /** Opens the question: a new conversation removes this one. */
  readonly onNew: () => void;
};

const FIELD_ID = 'agent-call-message';
const HINT_ID = 'agent-call-hint';

/** More than this can be higher than the block. The person must then be able to scroll it with the keyboard. */
const isLong = (text: string): boolean => text.length > 600 || text.split('\n', 16).length > 15;

function PlainText({ text, label, code = false, testId }: { readonly text: string; readonly label: string; readonly code?: boolean; readonly testId: string }): ReactElement {
  const shown = shownText(text);
  return (
    <pre
      style={ISOLATE}
      data-testid={testId}
      className={`wrap-anywhere max-h-96 overflow-y-auto whitespace-pre-wrap ${code ? 'text-xs' : 'font-sans text-sm'}`}
      {...(isLong(shown.text) ? { tabIndex: 0, role: 'group', 'aria-label': label } : {})}
    >
      {shown.text}
    </pre>
  );
}

function ConsoleNote({ children, testId }: { readonly children: ReactNode; readonly testId?: string }): ReactElement {
  return (
    <p className="flex min-w-0 flex-wrap items-baseline gap-2 text-sm" data-from="console" data-testid={testId}>
      <Badge tone="muted">Console</Badge>
      <span className="wrap-anywhere min-w-0">{children}</span>
    </p>
  );
}

/** A text of the agent. A screen reader says the quote, so the frame is not only a colour. */
function AgentFrame(props: { readonly text: string; readonly label: string; readonly code?: boolean; readonly testId: string }): ReactElement {
  return (
    <>
      <blockquote className="border-primary min-w-0 border-l-4 pl-3" data-from="agent">
        <PlainText {...props} />
      </blockquote>
      {shownText(props.text).cut ? <ConsoleNote>{CALL_COPY.shownStart}</ConsoleNote> : null}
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
        <AgentFrame text={tool.name} label="Name of the tool" testId="tool-name" />
      </Row>
      <Row name="Arguments">
        <AgentFrame code text={tool.args} label="Arguments of the tool" testId="tool-args" />
      </Row>
      <Row name="Result">
        {tool.result === null ? <ConsoleNote>{running ? CALL_COPY.waiting : CALL_COPY.noResult}</ConsoleNote> : <AgentFrame code text={tool.result} label="Result of the tool" testId="tool-result" />}
      </Row>
    </dl>
  );
}

function AnswerPart({ part, running }: { readonly part: Part; readonly running: boolean }): ReactElement | null {
  if (part.kind === 'tool') return <ToolCall tool={part} running={running} />;
  return part.text === '' ? null : <AgentFrame text={part.text} label="Text of the agent" testId="answer-text" />;
}

function RunItem({ run }: { readonly run: Run }): ReactElement {
  const running = run.end === null;
  const problem = run.end === null ? null : runProblemText(run.end);
  const isEmpty = run.parts.every((part) => part.kind === 'text' && part.text === '');
  return (
    <li className="flex min-w-0 flex-col gap-3" data-testid="call-run" data-end={run.end?.kind ?? 'running'}>
      <div className="bg-muted min-w-0 rounded p-3">
        <p className="text-muted-foreground text-xs">You</p>
        <PlainText text={run.question} label="Your message" testId="question-text" />
        {shownText(run.question).cut ? <ConsoleNote>{CALL_COPY.shownStart}</ConsoleNote> : null}
        {isLeftOut(run) ? <ConsoleNote testId="left-out">{run.end?.kind === 'failed' ? CALL_COPY.leftOutFailed : CALL_COPY.leftOut}</ConsoleNote> : null}
      </div>
      <div className="flex min-w-0 flex-col gap-2">
        <p className="text-muted-foreground text-xs">Agent</p>
        {run.parts.map((part) => (
          <AnswerPart key={part.key} part={part} running={running} />
        ))}
        {run.unassigned ? <ConsoleNote testId="unassigned">{isEmpty ? CALL_COPY.unassigned : CALL_COPY.partMissing}</ConsoleNote> : null}
        {isEmpty && !run.unassigned && run.end?.kind === 'done' ? <ConsoleNote>{CALL_COPY.noText}</ConsoleNote> : null}
        {run.end?.kind === 'stopped' ? <ConsoleNote>Stopped</ConsoleNote> : null}
        {problem === null ? null : <ConsoleNote testId="run-problem">{problem}</ConsoleNote>}
        {run.dropped === null ? null : (
          <ConsoleNote testId="dropped-fields">
            The gateway did not send these fields to the agent: <Untrusted>{run.dropped}</Untrusted>
          </ConsoleNote>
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
        <Button aria-haspopup="dialog" disabled={!hydrated || runs.length === 0} onClick={onNew}>
          New conversation
        </Button>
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
          {last === undefined ? '' : runStateText(last.end, last.unassigned)}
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
            <SubmitButton pending={running} disabled={!hydrated || blocked || draft.trim() === ''}>
              Send
            </SubmitButton>
            <Button disabled={!hydrated || !running} onClick={onStop}>
              Stop
            </Button>
          </div>
        </form>
      </div>
    </SectionCard>
  );
}
