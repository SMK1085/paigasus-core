// SPDX-License-Identifier: Apache-2.0
//
// The frame of the service-accounts section (SMA-636 spec § 4.6, § 5.4). CLIENT component. It owns
// ONE result region for every action of the section, the TokenPanel, and the code that runs an
// action. The server block renders it for EVERY section view kind (ok, error, denied), with
// `key={ownerPrn}` and the section body as children.
//
// WHY A FRAME. A successful issue revalidates the page (plan SPEC DEVIATION 8). The revalidated
// render can turn the section into a SectionError or a denial. That replaces the section body, but
// not this frame, so the TokenPanel and its token stay (rule 3). A move to another owner starts a
// new, empty frame.
//
// WHY ONE REGION. A row or panel control that succeeds often unmounts itself: a revoked key loses
// its Revoke button, an archived account loses every control. So every result, success or error,
// goes to this region, and no control holds the only copy of its result.
//
// TOASTS AND THE CONFIRM STEP (SMA-1107 spec § 3.1, § 5). "Revoke", "Archive" and "Allow model
// calls" succeed by removing their control, so their success text is a toast. A create and an issue
// keep their result here: it holds a link or a token. "Revoke" and "Archive" ask first, in ONE
// ConfirmDialog. The frame holds it, so it stays when the body turns into an error or a denial. A
// refusal and an unknown result stay in the dialog. A token is never in a toast.
//
// HOW AN ACTION RUNS. A control hands its form to the section, which calls a runner of this frame.
// The runner calls the action DIRECTLY in a transition, with `null` as the previous state. § 5.4
// rule 2 requires that for the issue action, because useActionState sends the previous state — the
// token — back to the server; the other actions follow the same path. A newer submission replaces
// the result of an older one (a generation counter), EXCEPT an issue result: a token that IAM
// minted is always shown (rule 4). While any action runs, every submit in the section is disabled
// (rule 5 needs that for an issue).
//
// A REJECTED ACTION. A network drop or a server fault rejects the action's promise. The runner
// catches it and puts a client-built error into the result region. It never rethrows: a rethrow
// reaches the (console) error boundary, which unmounts this frame and an open TokenPanel (rule 6).
'use client';

import { createContext, use, useCallback, useRef, useState, useTransition, type ReactElement, type ReactNode } from 'react';
import { ConfirmDialog, useToast } from '@paigasus/ui';
import { ZoneLink } from '@paigasus/app-shell';
import type { FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { linkHref } from '../../lib/paging';
import { serviceAccountIdOf } from '../(console)/service-accounts/service-account-id';
import type { CreateAction, IssueKeyAction, SectionResult, SimpleControl } from '../(console)/service-accounts/view';
import { FormError } from './form-error';
import { TokenPanel, type TokenPanelHandle } from './token-panel';

// An issue success never reaches ResultMessage's success branch: runIssue below hands a successful
// token straight to the TokenPanel and never calls setResult for it. So this table excludes
// 'issue' (controller F9).
type SuccessControl = Exclude<SimpleControl, 'issue'>;

const SUCCESS_TEXT: Readonly<Record<SuccessControl, string>> = {
  allow: 'Model calls allowed.',
  revoke: 'Key revoked.',
  archive: 'Service account archived.',
};

/** § 5.3: a generic answer to "Allow model calls" can come after IAM committed the grant. Since SMA-676 D9 a second grant is OK, not an error. */
const ALLOW_MAY_ALREADY = 'Model calls may already be allowed. The page was reloaded.';
/** § 5.4: a plain denial and IAM's D15 check both answer forbidden. */
const ISSUE_FORBIDDEN = 'You need permission to issue keys here and to grant every role this account holds.';
/** The action's promise rejected: no answer came back. The action can still have run on the server. */
const UNREACHED_TEXT = 'No answer came back from the server. Reload the page and check the result.';

/** A client-built error for a rejected action. It never reached IAM, so it has no correlation id. */
function unreachedError(): PaigasusError {
  return {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: UNREACHED_TEXT,
    correlationId: null,
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'transport', cause: 'network' },
  };
}

function overrideFor(control: SimpleControl, error: PaigasusError): string | undefined {
  if (control === 'allow' && error.presentation === 'generic') return ALLOW_MAY_ALREADY;
  if (control === 'issue' && error.presentation === 'forbidden') return ISSUE_FORBIDDEN;
  return undefined;
}

function ResultMessage({ result, path, saOffset }: { readonly result: SectionResult; readonly path: string; readonly saOffset: number }): ReactElement | null {
  if (result === null) return null;
  if (result.control === 'unreached') return <FormError error={result.error} message={UNREACHED_TEXT} />;
  if (result.control === 'token-lost') {
    return (
      <p role="alert" data-testid="token-lost" className="text-destructive text-sm font-medium">
        {`A key was issued but its token could not be shown. Revoke key ${result.prefix}.`}
      </p>
    );
  }
  if (result.control === 'create') {
    const state = result.state;
    if (state.kind === 'failed') return <FormError error={state.error} />;
    const id = serviceAccountIdOf(state.saPrn);
    const select =
      id === null ? null : (
        <ZoneLink prefetch={false} href={linkHref(path, { saOffset, sa: id })} className="underline">
          Select it
        </ZoneLink>
      );
    if (state.kind === 'partial') {
      return (
        <>
          <p role="status" className="flex flex-wrap gap-2 text-sm">
            <span>Service account created, but it cannot call models yet.</span>
            {select}
          </p>
          <FormError error={state.error} />
        </>
      );
    }
    return (
      <p role="status" className="flex flex-wrap gap-2 text-sm">
        <span>{state.granted ? 'Service account created. It can call models.' : 'Service account created. This IAM does not offer role administration, so it cannot call models from here.'}</span>
        {select}
      </p>
    );
  }
  if (result.control === 'issue') return <FormError error={result.state.error} message={overrideFor('issue', result.state.error)} />;
  // A success is a toast, so only a failure shows here.
  return result.state.ok ? null : <FormError error={result.state.error} message={overrideFor(result.control, result.state.error)} />;
}

/** The question before "Revoke" or "Archive". The form holds the fields of the action. */
export type Confirmation = {
  readonly control: Extract<SuccessControl, 'revoke' | 'archive'>;
  readonly testId: string;
  readonly title: string;
  readonly description: string;
  readonly confirmLabel: string;
  readonly form: FormData;
  readonly action: FormAction;
};

/** The action of the section that runs, or ran last. Only its button shows that it waits. */
export type RunningControl = 'create' | SimpleControl | null;

export type SectionRunner = {
  /** True while any action of the section runs. Every submit in the section is disabled then. */
  readonly busy: boolean;
  readonly running: RunningControl;
  /** Opens the confirm dialog. `opener` gets the focus back when the person cancels. */
  confirm(question: Confirmation, opener: HTMLButtonElement): void;
  /**
   * True while an issued token is visible in the TokenPanel (Finding B). Only the Issue key
   * submit reads this — revoke, archive, allow and create stay enabled, so key rotation (issue,
   * copy, revoke the old key) still works (rule 6). It never carries the token itself.
   */
  readonly tokenVisible: boolean;
  /** `onCreated` runs when IAM made the account (`created` or `partial`), also when a newer action replaced the result. */
  runCreate(action: CreateAction, form: FormData, onCreated?: () => void): void;
  run(control: SuccessControl, action: FormAction, form: FormData): void;
  runIssue(action: IssueKeyAction, form: FormData): void;
};

const RunnerContext = createContext<SectionRunner | null>(null);

/** The runners of the enclosing frame. The section renders only inside a ServiceAccountFrame. */
export function useSectionRunner(): SectionRunner {
  const runner = use(RunnerContext);
  if (runner === null) throw new Error('ServiceAccountSection must render inside ServiceAccountFrame.');
  return runner;
}

export type ServiceAccountFrameProps = {
  /** The page's full path, for the "Select it" link of a create result. */
  readonly path: string;
  /** The page's service-account offset, kept in the "Select it" link. */
  readonly saOffset: number;
  readonly children: ReactNode;
};

export function ServiceAccountFrame({ path, saOffset, children }: ServiceAccountFrameProps): ReactElement {
  const [result, setResult] = useState<SectionResult>(null);
  const [working, startWork] = useTransition();
  const [issuing, startIssue] = useTransition();
  const [tokenVisible, setTokenVisible] = useState(false);
  const [running, setRunning] = useState<RunningControl>(null);
  const toast = useToast();
  /** The question stays here while the dialog closes, so its text does not change. */
  const [question, setQuestion] = useState<{
    readonly open: boolean;
    readonly ask: Confirmation;
    readonly failure: { readonly error: PaigasusError; readonly message?: string | undefined } | null;
  } | null>(null);
  const openerRef = useRef<HTMLButtonElement | null>(null);
  const confirmedRef = useRef(false);
  const resultRef = useRef<HTMLDivElement>(null);
  const generationRef = useRef(0);
  const tokenPanelRef = useRef<TokenPanelHandle>(null);

  // Stable identity (Finding B): the TokenPanel effect that calls this on `pagehide` must not
  // re-subscribe its listener on every frame render.
  const onTokenClosed = useCallback(() => {
    setTokenVisible(false);
  }, []);

  // A state update after an `await` is not part of the transition. So each runner puts a refusal into a
  // second transition: it shows in the commit that ends `busy`. A token does not wait (§ 5.4 rule 4).
  function next(): number {
    generationRef.current += 1;
    setResult(null);
    return generationRef.current;
  }

  const runner: SectionRunner = {
    busy: working || issuing,
    tokenVisible,
    running,
    confirm(ask, opener) {
      openerRef.current = opener;
      confirmedRef.current = false;
      setQuestion({ open: true, ask, failure: null });
    },
    runCreate(action, form, onCreated) {
      const mine = next();
      setRunning('create');
      startWork(async () => {
        try {
          const state = await action(null, form);
          if (state !== null && state.kind !== 'failed') onCreated?.();
          if (state !== null && generationRef.current === mine) {
            startWork(() => {
              setResult({ control: 'create', state });
            });
          }
        } catch {
          if (generationRef.current === mine) {
            startWork(() => {
              setResult({ control: 'unreached', error: unreachedError() });
            });
          }
        }
      });
    },
    run(control, action, form) {
      const mine = next();
      setRunning(control);
      startWork(async () => {
        try {
          const state = await action(null, form);
          if (state?.ok === true) toast(SUCCESS_TEXT[control]);
          else if (state !== null && generationRef.current === mine) {
            startWork(() => {
              setResult({ control, state });
            });
          }
        } catch {
          if (generationRef.current === mine) {
            startWork(() => {
              setResult({ control: 'unreached', error: unreachedError() });
            });
          }
        }
      });
    },
    runIssue(action, form) {
      next();
      setRunning('issue');
      startIssue(async () => {
        // NO generation check anywhere here (§ 5.4 rule 4): a token that IAM minted is always
        // shown, and a rejected issue may still have minted a key, so the user must hear of it.
        let state: Awaited<ReturnType<IssueKeyAction>>;
        try {
          state = await action(null, form);
        } catch {
          startIssue(() => {
            setResult({ control: 'unreached', error: unreachedError() });
          });
          return;
        }
        if (state === null) return;
        if (!state.ok) {
          startIssue(() => {
            setResult({ control: 'issue', state });
          });
          return;
        }
        const panel = tokenPanelRef.current;
        // Only the prefix goes to the result region, never the token.
        if (panel === null) setResult({ control: 'token-lost', prefix: state.prefix });
        else {
          panel.show(state.token, state.prefix);
          // Finding B: the frame already knows the token just became visible at this call site,
          // so it sets the flag itself rather than reading it back from the panel.
          setTokenVisible(true);
        }
      });
    },
  };

  function runConfirmed(ask: Confirmation): void {
    next();
    setRunning(ask.control);
    setQuestion((current) => (current === null ? null : { ...current, failure: null }));
    const fail = (error: PaigasusError, message: string | undefined): void => {
      // A state update after an `await` is not part of the transition. The second `startWork` makes the
      // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
      startWork(() => {
        setQuestion((current) => (current === null ? null : { ...current, failure: { error, message } }));
      });
    };
    startWork(async () => {
      try {
        const state = await ask.action(null, ask.form);
        if (state === null) return;
        if (!state.ok) {
          fail(state.error, overrideFor(ask.control, state.error));
          return;
        }
        confirmedRef.current = true;
        setQuestion((current) => (current === null ? null : { ...current, open: false }));
        toast(SUCCESS_TEXT[ask.control]);
      } catch {
        fail(unreachedError(), UNREACHED_TEXT);
      }
    });
  }

  return (
    <RunnerContext value={runner}>
      <div className="flex flex-col gap-4">
        <div ref={resultRef} tabIndex={-1} data-testid="sa-result" className="flex flex-col gap-2">
          <ResultMessage result={result} path={path} saOffset={saOffset} />
          <TokenPanel ref={tokenPanelRef} onClosed={onTokenClosed} />
        </div>
        {children}
      </div>
      {question === null ? null : (
        <ConfirmDialog
          data-testid={question.ask.testId}
          open={question.open}
          onOpenChange={(open) => {
            setQuestion((current) => (current === null ? null : { ...current, open }));
          }}
          title={question.ask.title}
          description={question.ask.description}
          confirmLabel={question.ask.confirmLabel}
          pending={working}
          error={question.failure === null ? undefined : <FormError error={question.failure.error} message={question.failure.message} />}
          onConfirm={() => {
            runConfirmed(question.ask);
          }}
          onCloseAutoFocus={(event) => {
            // After a success the button that asked is gone, so the focus goes to the result region.
            if (!confirmedRef.current && openerRef.current?.isConnected === true) return;
            event.preventDefault();
            resultRef.current?.focus();
          }}
        />
      )}
    </RunnerContext>
  );
}
