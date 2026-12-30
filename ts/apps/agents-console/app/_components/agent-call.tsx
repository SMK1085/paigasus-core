// SPDX-License-Identifier: Apache-2.0
//
// The conversation with one external agent (SMA-1069). CLIENT component. It holds the state and the wiring
// only: the rules are in agent-call-model.ts, the request is in agent-call-run.ts and the markup is in
// agent-call-view.tsx. The conversation is only in the memory of this tab. The browser never holds a token:
// it posts to the route of this zone.
'use client';

import { useEffect, useRef, useState, type ReactElement } from 'react';
import { ConfirmDialog, useHydrated, useToast } from '@paigasus/ui';
import { CALL_COPY, newConversationText } from './agent-call-copy';
import { AgentCallView } from './agent-call-view';
import { draftAfter, historyOf, isBlocked, leftOutMessages, newRun, type Run } from './agent-call-model';
import { createDrains, runAgentCall } from './agent-call-run';
import { Untrusted } from './untrusted';

export function AgentCall({ orgId, label, returnTo }: { readonly orgId: string; readonly label: string; readonly returnTo: string }): ReactElement {
  const [runs, setRuns] = useState<readonly Run[]>([]);
  const [draft, setDraft] = useState('');
  const [asking, setAsking] = useState(false);
  const hydrated = useHydrated();
  const toast = useToast();
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  // The lock of a send. A ref, because two clicks can come before React renders the disabled button.
  const activeRef = useRef<AbortController | null>(null);
  // The calls whose run is over, while the page still reads the rest of the answer.
  const [drains] = useState(createDrains);
  // Made at the first send, so the server render holds no random id. A new conversation clears it.
  const threadIdRef = useRef<string | null>(null);
  /** The dialog closes because of its confirm button. */
  const confirmedRef = useRef(false);

  // A navigation away closes the request, so the gateway closes its request to the agent.
  useEffect(
    () => () => {
      activeRef.current?.abort();
      drains.closeAll();
    },
    [drains],
  );

  const last = runs.at(-1);
  const running = last !== undefined && last.end === null;

  async function send(): Promise<void> {
    const question = draft;
    if (activeRef.current !== null || question.trim() === '' || isBlocked(runs)) return;
    const controller = new AbortController();
    activeRef.current = controller;
    threadIdRef.current ??= crypto.randomUUID();
    const id = crypto.randomUUID();
    const messages = historyOf(runs, { id, question });
    const run = newRun(id, question, messages, leftOutMessages(runs));
    setRuns((all) => [...all, run]);
    setDraft('');
    // The Send button is now disabled, and a disabled button drops the focus.
    fieldRef.current?.focus();
    const { closed } = await runAgentCall({
      run,
      body: { org: orgId, agent: label, threadId: threadIdRef.current, runId: run.id, messages },
      signal: controller.signal,
      // After "New conversation" the run is not in the list, so a late event has no effect.
      onChange: (next) => {
        setRuns((all) => all.map((item) => (item.id === next.id ? next : item)));
        // The next request does not hold this message. The text goes back, if the field is still empty.
        if (activeRef.current === controller) setDraft((text) => draftAfter(text, next));
      },
    });
    drains.add(controller, closed);
    if (activeRef.current === controller) activeRef.current = null;
  }

  function stop(): void {
    activeRef.current?.abort();
    fieldRef.current?.focus();
  }

  function startAgain(): void {
    activeRef.current?.abort();
    drains.closeAll();
    activeRef.current = null;
    threadIdRef.current = null;
    setRuns([]);
    confirmedRef.current = true;
    toast(newConversationText(label));
    setAsking(false);
  }

  return (
    <>
      <AgentCallView
        runs={runs}
        draft={draft}
        running={running}
        hydrated={hydrated}
        returnTo={returnTo}
        fieldRef={fieldRef}
        onDraft={setDraft}
        onSend={() => void send()}
        onStop={stop}
        onNew={() => {
          confirmedRef.current = false;
          setAsking(true);
        }}
      />
      {/* The question is about the conversation, not about one run. So it stays when a run ends below it. */}
      <ConfirmDialog
        data-testid="new-conversation-confirm"
        open={asking}
        onOpenChange={setAsking}
        title={CALL_COPY.newTitle}
        description={CALL_COPY.newBody}
        confirmLabel={CALL_COPY.newConfirm}
        onConfirm={startAgain}
        onCloseAutoFocus={(event) => {
          // After a cancel, the focus goes back to the button. After a confirm, that button is disabled.
          if (!confirmedRef.current) return;
          event.preventDefault();
          fieldRef.current?.focus();
        }}
      >
        <p className="text-sm wrap-anywhere">
          Agent: <Untrusted>{label}</Untrusted>
        </p>
      </ConfirmDialog>
    </>
  );
}
