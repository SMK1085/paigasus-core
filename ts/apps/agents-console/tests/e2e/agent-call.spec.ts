// SPDX-License-Identifier: Apache-2.0
//
// The call page of an external agent (SMA-1069) in a real browser, against the built server and a fake
// gateway with the contract of SMA-1040. No unit test proves this, so these tests are the only proof of the
// mounted wiring: the answer in parts, Stop, two sends, the focus and the thread id.
import type { Locator, Page } from '@playwright/test';
import { callTool, FINISHED, gatewayError, RAW_GATEWAY_TEXT, say, sse, STARTED, toolResult, type GatewayAnswer } from '../support/fake-agent-gateway';
import { expect, test, type Harness } from './support/harness';
import { signIn } from './support/login';
import { AGENTS_PATH } from './support/ops-page';
import { EXTERNAL_AGENT_ID, EXTERNAL_AGENT_LABEL, NEW_EXTERNAL_AGENT_ID, ORG_ID } from './support/world';

const AGENT_PATH = `${AGENTS_PATH}/external/${EXTERNAL_AGENT_ID}`;
const CALL_PATH = `${AGENT_PATH}/call`;
const RUN_PATH = '/agents/api/agent-run';

type SentBody = {
  readonly threadId: string;
  readonly runId: string;
  readonly messages: readonly { readonly id: string; readonly role: string; readonly content?: string; readonly toolCallId?: string; readonly error?: string }[];
};

const field = (page: Page): Locator => page.getByLabel('Message', { exact: true });
const button = (page: Page, name: string): Locator => page.getByRole('button', { name, exact: true });
const lastRun = (page: Page): Locator => page.getByTestId('call-run').last();
const problem = (page: Page): Locator => page.getByRole('alert').getByTestId('call-problem');
const bodies = (harness: Harness): SentBody[] => harness.gateway.runs.map((run) => run.body as SentBody);
const stream = (...steps: Extract<GatewayAnswer, { kind: 'stream' }>['steps']): GatewayAnswer => ({ kind: 'stream', steps });
const HOLD = { hold: true } as const;

async function send(page: Page, text: string): Promise<void> {
  await field(page).fill(text);
  await button(page, 'Send').click();
}
const question = (page: Page): Locator => page.getByRole('alertdialog', { name: 'Start a new conversation?' });
const toasts = (page: Page): Locator => page.getByTestId('toast-region');

async function startAgain(page: Page): Promise<void> {
  await button(page, 'New conversation').click();
  await question(page).getByRole('button', { name: 'Remove and start new' }).click();
  await expect(question(page)).toHaveCount(0);
}
async function expectEnd(page: Page, end: string): Promise<void> {
  await expect(lastRun(page)).toHaveAttribute('data-end', end);
}

test('a person opens the page from the agent, and the answer and a tool call come in parts', async ({ page, harness }) => {
  harness.gateway.setAnswer(
    stream(
      sse(STARTED),
      say('m1', 'Check'),
      HOLD,
      sse({ type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'ing.' }),
      callTool('t1', 'lookup', '{"q":"spike"}'),
      HOLD,
      toolResult('t1', 'found it'),
      say('m2', 'Done.'),
      sse(FINISHED),
    ),
  );
  const { accessToken } = await signIn(page, harness, AGENT_PATH);
  await page.getByRole('link', { name: 'Call', exact: true }).click();
  await page.waitForURL(harness.url(CALL_PATH));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(`Call ${EXTERNAL_AGENT_LABEL}`);

  await send(page, 'Find the spike.');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Check');
  await expect(page.getByTestId('call-state')).toHaveText('The agent answers.');
  await expect(field(page)).toBeFocused();
  harness.gateway.release();
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Checking.');
  const tool = page.getByTestId('tool-call');
  await expect(tool.getByTestId('tool-name')).toHaveText('lookup');
  await expect(tool.getByTestId('tool-args')).toHaveText('{"q":"spike"}');
  await expect(tool).toContainText('The tool gave no result yet.');
  harness.gateway.release();
  await expect(tool.getByTestId('tool-result')).toHaveText('found it');
  await expect(lastRun(page).getByTestId('answer-text').last()).toHaveText('Done.');
  await expectEnd(page, 'done');
  await expect(page.getByTestId('call-state')).toHaveText('The answer is complete.');
  await expect(problem(page)).toHaveCount(0);

  expect(harness.gateway.runs).toHaveLength(1);
  expect(harness.gateway.runs[0]).toMatchObject({ method: 'POST', path: `/agents/${EXTERNAL_AGENT_LABEL}/ag-ui`, headers: { authorization: `Bearer ${accessToken}`, 'paigasus-org': ORG_ID } });
  expect(Object.keys(bodies(harness)[0] ?? {}).sort()).toEqual(['messages', 'runId', 'threadId']);
});

test('Stop closes the request to the gateway, and the next request has a result for the open tool call', async ({ page, harness }) => {
  harness.gateway.setAnswer(
    stream(sse(STARTED), say('m1', 'Wait'), sse({ type: 'TOOL_CALL_START', toolCallId: 't1', toolCallName: 'slow' }, { type: 'TOOL_CALL_ARGS', toolCallId: 't1', delta: '{"cut": "in the mid' }), HOLD),
  );
  await signIn(page, harness, CALL_PATH);
  await send(page, 'first');
  await expect(page.getByTestId('tool-name')).toHaveText('slow');
  expect(harness.gateway.closed()).toBe(0);
  await button(page, 'Stop').click();
  await expectEnd(page, 'stopped');
  await expect.poll(() => harness.gateway.closed()).toBe(1);
  await expect(page.getByTestId('call-state')).toHaveText('You stopped the call.');
  await expect(page.getByTestId('tool-call')).toContainText('No result.');
  await expect(field(page)).toBeFocused();

  harness.gateway.setAnswer(stream(say('m1', 'Again.'), sse(FINISHED)));
  await send(page, 'second');
  await expectEnd(page, 'done');
  const [first, second] = bodies(harness);
  expect(second?.threadId).toBe(first?.threadId);
  expect(second?.runId).not.toBe(first?.runId);
  expect(second?.messages).toMatchObject([
    { role: 'user', content: 'first' },
    { role: 'assistant', content: 'Wait', toolCalls: [{ id: 't1', function: { name: 'slow', arguments: '{}' } }] },
    { role: 'tool', toolCallId: 't1', content: 'The tool call has no result. The run ended before the tool gave one.' },
    { role: 'user', content: 'second' },
  ]);
  // Helikon gives `content` and `error` to the model, so the text is in one of them only.
  expect(second?.messages[2]).not.toHaveProperty('error');
});

test('Stop before the first byte closes the request to the gateway', async ({ page, harness }) => {
  harness.gateway.setAnswer({ kind: 'silent' });
  await signIn(page, harness, CALL_PATH);
  await send(page, 'first');
  await expect.poll(() => harness.gateway.runs.length).toBe(1);
  await button(page, 'Stop').click();
  await expectEnd(page, 'stopped');
  await expect.poll(() => harness.gateway.closed()).toBe(1);
});

test('a navigation away closes the request to the gateway', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(say('m1', 'Wait'), HOLD));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'first');
  await expect(page.getByTestId('answer-text')).toHaveText('Wait');
  await page.getByRole('navigation', { name: 'Breadcrumb' }).getByRole('link', { name: EXTERNAL_AGENT_LABEL }).click();
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect.poll(() => harness.gateway.closed()).toBe(1);
});

test('two sends at the same time make one call', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(say('m1', 'One'), HOLD, sse(FINISHED)));
  await signIn(page, harness, CALL_PATH);
  await field(page).fill('first');
  await button(page, 'Send').evaluate((element: HTMLElement) => {
    element.click();
    element.click();
  });
  await expect(page.getByTestId('answer-text')).toHaveText('One');
  await expect(button(page, 'Send')).toBeDisabled();
  // The person can write the next message, and Send stays off until the run ends.
  await field(page).fill('next');
  await expect(button(page, 'Send')).toBeDisabled();
  harness.gateway.release();
  await expect(button(page, 'Send')).toBeEnabled();
  expect(harness.gateway.runs).toHaveLength(1);
  await expect(page.getByTestId('call-run')).toHaveCount(1);
});

test('a new conversation has a new thread id and no old message, also while an answer runs', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  await expect(button(page, 'New conversation')).toBeDisabled();
  await send(page, 'one');
  await expectEnd(page, 'done');
  harness.gateway.setAnswer(stream(say('m1', 'Wait'), HOLD, say('m2', 'late'), sse(FINISHED)));
  await send(page, 'two');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Wait');
  await startAgain(page);
  await expect(toasts(page)).toContainText(`New conversation with \u2068${EXTERNAL_AGENT_LABEL}\u2069.`);
  await expect(page.getByTestId('call-run')).toHaveCount(0);
  await expect.poll(() => harness.gateway.closed()).toBe(1);
  await expect(field(page)).toBeFocused();
  harness.gateway.setAnswer(stream(say('m1', 'Fresh.'), sse(FINISHED)));
  await send(page, 'three');
  await expectEnd(page, 'done');
  await expect(page.getByTestId('call-run')).toHaveCount(1);

  const [one, two, three] = bodies(harness);
  expect(two?.threadId).toBe(one?.threadId);
  expect(three?.threadId).not.toBe(one?.threadId);
  expect(three?.messages.map((message) => message.content)).toEqual(['three']);
});

test('the end of an answer does not close the question about a new conversation, and Cancel keeps all messages', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(say('m1', 'Wait'), HOLD, say('m2', 'late'), sse(FINISHED)));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'one');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Wait');
  await button(page, 'New conversation').click();
  await expect(question(page)).toContainText(EXTERNAL_AGENT_LABEL);
  await expect(question(page)).toContainText('a tool can still run in the agent');
  harness.gateway.release();
  await expectEnd(page, 'done');
  await expect(question(page)).toBeVisible();
  await question(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(question(page)).toHaveCount(0);
  await expect(button(page, 'New conversation')).toBeFocused();
  await expect(lastRun(page).getByTestId('answer-text').last()).toHaveText('late');
  await expect(toasts(page)).not.toContainText('New conversation');
});

test('a late event of a removed run changes neither the new run nor its dialog', async ({ page, harness }) => {
  // The browser keeps the first answer open after the abort, so its late events really arrive in the page.
  await page.addInitScript(() => {
    const real = window.fetch.bind(window);
    const late: ReadableStreamDefaultController<Uint8Array>[] = [];
    const text = (event: unknown): Uint8Array => new TextEncoder().encode(`data: ${JSON.stringify(event)}\n\n`);
    Object.assign(window, {
      sendLate: () => {
        for (const controller of late) {
          controller.enqueue(text({ type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'LATE' }));
          controller.enqueue(text({ type: 'RUN_ERROR', message: 'x', code: 'LATE' }));
        }
      },
    });
    let first = true;
    window.fetch = (input, init) => {
      if (!first || input !== '/agents/api/agent-run') return real(input, init);
      first = false;
      const body = new ReadableStream<Uint8Array>({
        start: (controller) => {
          late.push(controller);
          controller.enqueue(text({ type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Old' }));
        },
      });
      return Promise.resolve(new Response(body, { headers: { 'content-type': 'text/event-stream' } }));
    };
  });
  await signIn(page, harness, CALL_PATH);
  await send(page, 'old');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Old');
  await startAgain(page);

  harness.gateway.setAnswer(stream(say('m1', 'New'), HOLD, sse(FINISHED)));
  await send(page, 'new');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('New');
  await button(page, 'New conversation').click();
  await page.evaluate(() => (window as unknown as { sendLate: () => void }).sendLate());
  await expect(question(page)).toBeVisible();
  await question(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('call-run')).toHaveCount(1);
  await expect(lastRun(page)).toHaveAttribute('data-end', 'running');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('New');
  await expect(problem(page)).toHaveCount(0);
  // The lock and Stop belong to the new run.
  await expect(button(page, 'Stop')).toBeEnabled();
  harness.gateway.release();
  await expectEnd(page, 'done');
});

test('an open answer of one agent does not show on the page of another agent', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(say('m1', 'Wait'), HOLD, say('m2', 'late'), sse(FINISHED)));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'first');
  await expect(page.getByTestId('answer-text')).toHaveText('Wait');
  // Only links from here on, so the browser keeps the same document.
  await page.evaluate(() => Object.assign(window, { sameDocument: true }));
  await page.getByRole('navigation', { name: 'Breadcrumb' }).getByRole('link', { name: 'Agents', exact: true }).click();
  await page.getByRole('link', { name: 'Register external agent' }).click();
  await page.getByLabel('Label').fill('price-watch');
  await page.getByLabel('URL').fill('https://prices.example.com/ag-ui');
  await page.getByRole('checkbox', { name: 'Interactive: a live call through the gateway' }).check();
  await page.getByRole('button', { name: 'Register agent' }).click();
  const other = `${AGENTS_PATH}/external/${NEW_EXTERNAL_AGENT_ID}`;
  await page.waitForURL(harness.url(other));
  await page.getByRole('link', { name: 'Call', exact: true }).click();
  await page.waitForURL(harness.url(`${other}/call`));
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('Call price-watch');
  expect(await page.evaluate(() => 'sameDocument' in window)).toBe(true);
  await expect.poll(() => harness.gateway.closed()).toBe(1);
  harness.gateway.release();
  await field(page).fill('x');
  await expect(page.getByTestId('call-run')).toHaveCount(0);
  await expect(page.getByTestId('call-state')).toBeEmpty();
  await expect(problem(page)).toHaveCount(0);
});

test('a person with no role gets a clear text, and the message comes back into the field', async ({ page, harness }) => {
  // The person can read and manage the agent, so the page opens. Only the gateway checks InvokeAgent.
  harness.gateway.setMayInvoke(false);
  await signIn(page, harness, CALL_PATH);
  await send(page, 'hello');
  await expectEnd(page, 'refused');
  await expect(problem(page)).toContainText('You need the role agent_user on the organization or on this agent');
  await expect(problem(page).getByTestId('correlation-id')).not.toBeEmpty();
  await expect(field(page)).toHaveValue('hello');
  expect(await page.content()).not.toContain(RAW_GATEWAY_TEXT);

  harness.gateway.setMayInvoke(true);
  // The agent did not get the message, so the next request does not hold it two times.
  harness.gateway.setAnswer(stream(say('m1', 'Hi.'), sse(FINISHED)));
  await button(page, 'Send').click();
  await expectEnd(page, 'done');
  await expect(problem(page)).toHaveCount(0);
  expect(bodies(harness)[1]?.messages.map((message) => message.content)).toEqual(['hello']);
});

test('each other answer of the gateway has its own text', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  const cases: readonly [GatewayAnswer, string][] = [
    [{ kind: 'error', status: 404, body: '' }, 'The gateway has no route for external agents.'],
    [gatewayError(403, 'insufficient-permissions'), 'The gateway did not permit this call. The right to read or to manage an agent does not include the right to call it.'],
    [gatewayError(429, 'rate-limited'), 'Too many requests, or too many calls to agents that are open at the same time.'],
    [gatewayError(502, 'agent-unavailable'), 'The gateway got no valid answer from the agent.'],
    [gatewayError(502, 'agent-credential-refused'), 'The agent refused the authentication of the gateway.'],
    [gatewayError(502, 'agent-credential-unavailable'), 'The gateway could not open the credential of this agent.'],
    [gatewayError(503, 'agent-registry-unavailable'), 'The gateway cannot read the list of the agents now.'],
  ];
  for (const [answer, text] of cases) {
    harness.gateway.setAnswer(answer);
    await send(page, text);
    await expect(problem(page)).toContainText(text);
    await expect(button(page, 'Send')).toBeEnabled();
  }
  expect(await page.content()).not.toContain(RAW_GATEWAY_TEXT);
});

test('an unknown event does not break the page, a cut stream says it, and an error shows its code only', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  harness.gateway.setAnswer(stream(':\n\n', sse({ type: 'A_NEW_EVENT', value: { a: 1 } }), say('m1', 'Fine.'), sse(FINISHED)));
  await send(page, 'unknown');
  await expectEnd(page, 'done');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Fine.');

  harness.gateway.setAnswer(stream(say('m1', 'Half'), HOLD, { drop: true }));
  await send(page, 'cut');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Half');
  harness.gateway.release();
  await expectEnd(page, 'cut');
  await expect(problem(page)).toContainText('The answer ended before it was complete.');

  // The agent ends its stream early: the gateway adds a RUN_ERROR of its own.
  harness.gateway.setAnswer(stream(say('m1', 'Early')));
  await send(page, 'early end');
  await expectEnd(page, 'failed');
  await expect(problem(page)).toContainText('The connection to the agent ended before the end of the run.');
  await expect(problem(page).getByTestId('problem-code')).toHaveText('agent-unavailable');

  harness.gateway.setAnswer(stream(sse({ type: 'RUN_ERROR', message: RAW_GATEWAY_TEXT, code: 'agent-stream-limit' })));
  await send(page, 'limit');
  await expect(problem(page)).toContainText('The answer reached a time limit of the gateway');
  await expect(problem(page).getByTestId('problem-code')).toHaveText('agent-stream-limit');
  expect(await page.content()).not.toContain(RAW_GATEWAY_TEXT);
});

test('an answer that is only in a snapshot shows, and the next request holds it', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  harness.gateway.setAnswer((run) => {
    const { messages } = run.body as SentBody;
    return stream(sse({ type: 'MESSAGES_SNAPSHOT', messages: [...messages, { id: `a${String(messages.length)}`, role: 'assistant', content: `Answer ${String(messages.length)}` }] }, FINISHED));
  });
  await send(page, 'one');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Answer 1');
  await send(page, 'two');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Answer 3');
  expect(bodies(harness)[1]?.messages.map((message) => message.content)).toEqual(['one', 'Answer 1', 'two']);
});

test('a final message that is only in the snapshot shows after the streamed text, one time, and the next request holds it', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  harness.gateway.setAnswer((run) => {
    const { messages } = run.body as SentBody;
    const answers = [
      { id: 'm1', role: 'assistant', content: 'Checking.' },
      { id: 'm2', role: 'assistant', content: 'Order cancelled.' },
    ];
    return stream(say('m1', 'Checking.'), sse({ type: 'MESSAGES_SNAPSHOT', messages: [...messages, ...answers] }, FINISHED));
  });
  await send(page, 'one');
  await expectEnd(page, 'done');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText(['Checking.', 'Order cancelled.']);
  await expect(page.getByTestId('call-state')).toHaveText('The answer is complete.');

  harness.gateway.setAnswer((run) =>
    stream(say('m3', 'Hi.'), sse({ type: 'MESSAGES_SNAPSHOT', messages: [...(run.body as SentBody).messages, { id: 'other', role: 'assistant', content: 'Hi, all.' }] }, FINISHED)),
  );
  await send(page, 'two');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Hi.');
  await expect(lastRun(page).getByTestId('unassigned')).toContainText('A part of the answer can be missing here.');
  await expect(page.getByTestId('call-state')).toHaveText('The answer ended. The page does not show all of it.');
  expect(bodies(harness)[1]?.messages.map((message) => message.content)).toEqual(['one', 'Checking.', 'Order cancelled.', 'two']);
});

test('an error page of a proxy says that the agent may have the message', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  await page.route(`**${RUN_PATH}`, (route) => route.fulfill({ status: 504, contentType: 'text/html', body: '<html>upstream request timeout</html>' }));
  await send(page, 'Cancel the order.');
  await expectEnd(page, 'refused');
  await expect(problem(page)).toContainText('The agent may have the message. Check its effects before you send it again.');
  await expect(problem(page)).not.toContainText('Try again');
});

test('a message that the next request does not hold goes back into the field, but never over a new text', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  const error = sse({ type: 'RUN_ERROR', message: RAW_GATEWAY_TEXT, code: 'THREAD_BUSY' });
  harness.gateway.setAnswer(stream(error));
  await send(page, 'order 17');
  await expectEnd(page, 'failed');
  await expect(field(page)).toHaveValue('order 17');
  await expect(lastRun(page).getByTestId('left-out')).toContainText('The next message does not hold this message.');

  harness.gateway.setAnswer(stream(sse(STARTED), HOLD, error));
  await button(page, 'Send').click();
  await expect.poll(() => harness.gateway.runs.length).toBe(2);
  await field(page).fill('a new text');
  harness.gateway.release();
  await expectEnd(page, 'failed');
  await expect(field(page)).toHaveValue('a new text');
  await expect(page.getByTestId('left-out')).toHaveCount(2);

  harness.gateway.setAnswer(stream(say('m1', 'Hi.'), sse(FINISHED)));
  await button(page, 'Send').click();
  await expectEnd(page, 'done');
  await expect(page.getByTestId('left-out')).toHaveCount(2);
  expect(bodies(harness)[2]?.messages.map((message) => message.content)).toEqual(['a new text']);
});

test('a text with very many line ends, a long id and half of a character do not break the conversation', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  const id = 'c'.repeat(317);
  harness.gateway.setAnswer(stream(say('m'.repeat(257), `${'\n'.repeat(5_000)}\ud83d`), callTool(id, 'lookup', '{}'), toolResult(id, 'x'), sse(FINISHED)));
  await send(page, 'one');
  await expectEnd(page, 'done');
  // Send stays near the answer: each text has its own scroll bar.
  const top = await lastRun(page).evaluate((element) => element.getBoundingClientRect().height);
  expect(top).toBeLessThan(1_000);
  const text = lastRun(page).getByTestId('answer-text');
  await text.focus();
  await page.keyboard.press('End');
  await expect.poll(() => text.evaluate((element) => element.scrollTop)).toBeGreaterThan(1_000);
  harness.gateway.setAnswer(stream(say('m', 'Two.'), sse(FINISHED)));
  await send(page, 'two');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Two.');
  expect(bodies(harness)[1]?.messages[1]?.id).toHaveLength(257);
});

test('after the end of a run the page reads the rest for longer than the 5 s of the gateway, and the next message can go at once', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  harness.gateway.setAnswer(stream(say('m1', 'One'), sse(FINISHED), HOLD));
  await send(page, 'one');
  await expectEnd(page, 'done');
  const ended = Date.now();
  expect(harness.gateway.closed()).toBe(0);
  harness.gateway.setAnswer(stream(say('m2', 'Two'), sse(FINISHED)));
  await send(page, 'two');
  await expect(lastRun(page).getByTestId('answer-text')).toHaveText('Two');
  expect(harness.gateway.closed()).toBe(0);
  await page.waitForTimeout(5_500 - (Date.now() - ended));
  expect(harness.gateway.closed()).toBe(0);
  // The agent holds the first stream open, so the page closes it.
  await expect.poll(() => harness.gateway.closed()).toBe(1);
});

test('a new conversation and a navigation away close a request that reads the rest at once', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  harness.gateway.setAnswer(stream(say('m1', 'One'), sse(FINISHED), HOLD));
  await send(page, 'one');
  await expectEnd(page, 'done');
  expect(harness.gateway.closed()).toBe(0);
  await startAgain(page);
  await expect.poll(() => harness.gateway.closed(), { timeout: 3_000 }).toBe(1);
  await send(page, 'two');
  await expectEnd(page, 'done');
  expect(harness.gateway.closed()).toBe(1);
  await page.getByRole('navigation', { name: 'Breadcrumb' }).getByRole('link', { name: EXTERNAL_AGENT_LABEL }).click();
  await expect.poll(() => harness.gateway.closed(), { timeout: 3_000 }).toBe(2);
});

test('an interrupt says that the page cannot answer, and only a new conversation goes on', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(callTool('t1', 'pay', '{}'), sse({ type: 'RUN_FINISHED', outcome: { type: 'interrupt', interrupts: [{ id: 'i', reason: 'tool_call' }] } })));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'Pay.');
  await expect(problem(page)).toContainText('The agent waits for an approval. This page cannot answer it.');
  await expect(button(page, 'Send')).toBeDisabled();
  await expect(field(page)).toHaveAttribute('readonly', '');
  await startAgain(page);
  await expect(problem(page)).toHaveCount(0);
  await field(page).fill('Hello.');
  await expect(button(page, 'Send')).toBeEnabled();
});

test('an error after an interrupt keeps the conversation blocked', async ({ page, harness }) => {
  // The gateway adds a RUN_ERROR when the agent ends its stream with no terminal event.
  harness.gateway.setAnswer(stream(callTool('t1', 'pay', '{}'), sse({ type: 'CUSTOM', name: 'on_interrupt', value: '{}' })));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'Pay.');
  await expectEnd(page, 'interrupted');
  await expect(problem(page)).toContainText('The agent waits for an approval.');
  await expect(field(page)).toHaveAttribute('readonly', '');
});

test('a Stop after an interrupt keeps the conversation blocked', async ({ page, harness }) => {
  harness.gateway.setAnswer(stream(callTool('t1', 'pay', '{}'), sse({ type: 'CUSTOM', name: 'on_interrupt', value: '{}' }), HOLD));
  await signIn(page, harness, CALL_PATH);
  await send(page, 'Pay.');
  await expect(page.getByTestId('tool-name')).toHaveText('pay');
  await button(page, 'Stop').click();
  await expectEnd(page, 'interrupted');
  await expect(field(page)).toHaveAttribute('readonly', '');
});

test('an ended session gives the login in a new tab, and the conversation stays', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  await send(page, 'one');
  await expectEnd(page, 'done');
  await page.context().clearCookies();
  await send(page, 'two');
  await expect(problem(page)).toContainText('Your session has ended.');
  await expect(problem(page).getByRole('link', { name: 'Sign in again' })).toHaveAttribute('target', '_blank');
  await expect(page.getByTestId('call-run')).toHaveCount(2);
  expect(harness.gateway.runs).toHaveLength(1);
});

test('the text of an agent makes no element and no request, and a very long text is cut', async ({ page, harness }) => {
  const evil = '<img src="/agents/evil.png"><a href="https://evil.test">x</a><script>window.evil = 1</script>';
  harness.gateway.setAnswer(stream(say('m1', evil), callTool('t1', evil, evil), toolResult('t1', evil), say('m2', 'x'.repeat(150_000)), sse(FINISHED)));
  await signIn(page, harness, CALL_PATH);
  const requested: string[] = [];
  page.on('request', (request) => requested.push(request.url()));
  await send(page, evil);
  await expectEnd(page, 'done');
  await expect(lastRun(page).getByTestId('answer-text').first()).toHaveText(evil);
  await expect(page.getByTestId('call-run').locator('img, a, script')).toHaveCount(0);
  expect((await lastRun(page).getByTestId('answer-text').last().innerText()).length).toBe(20_000);
  await expect(lastRun(page)).toContainText('The page shows only the first 20,000 characters.');
  // The page also prefetches the links of the menu. Nothing asks for an address in the text of the agent.
  expect(requested.map((url) => new URL(url).pathname)).toContain(RUN_PATH);
  expect(requested.filter((url) => url.includes('evil'))).toEqual([]);
});

test('a request with a foreign Origin, with no Origin or with no session is refused before a gateway call', async ({ page, harness }) => {
  await signIn(page, harness, CALL_PATH);
  const data = { org: ORG_ID, agent: EXTERNAL_AGENT_LABEL, threadId: 't', runId: 'r', messages: [{ id: 'u', role: 'user', content: 'x' }] };
  const post = async (origin: string | null): Promise<number> => (await page.request.post(harness.url(RUN_PATH), { data, headers: origin === null ? {} : { origin }, maxRedirects: 0 })).status();
  expect(await post('https://evil.test')).toBe(403);
  expect(await post(null)).toBe(403);
  await page.context().clearCookies();
  expect(await post(harness.origin)).toBe(401);
  expect(harness.gateway.runs).toEqual([]);
});
