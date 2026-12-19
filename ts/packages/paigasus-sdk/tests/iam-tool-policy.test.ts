// SPDX-License-Identifier: Apache-2.0
//
// SMA-917: the tool policy client, the grant enums and the reason lookup are reachable from the
// SDK. The transport mock follows tests/iam-factory.test.ts.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ContextValues, StreamResponse, Transport, UnaryResponse } from '@connectrpc/connect';
import type { DescMessage, DescMethodStreaming, DescMethodUnary, MessageInitShape } from '@bufbuild/protobuf';

// `HeadersInit` is declared by connect's own d.ts against the DOM lib, which this package's
// tsconfig deliberately excludes (spec § 6.2 layer 4), so the name itself does not resolve here.
// `unknown` is a supertype of every member of that union, so it still satisfies the interface's
// contravariant parameter position (type-only fix, forced by tsc).
type HeaderParam = unknown;

// SMA-575 AC 1. `RecordedCall` is a type alias, so the hoisting rule below does not apply to it —
// types are erased before `vi.hoisted`'s factory ever runs.
type RecordedCall = { readonly method: DescMethodUnary | DescMethodStreaming; readonly input: unknown; readonly contextValues: ContextValues | undefined };

// `vi.hoisted`, not a plain `const` — see tests/transport-wiring.test.ts:9-22 for why: vi.mock's
// factory is hoisted above every top-level statement in the file, so a factory closing over a
// plain `const` throws a TDZ ReferenceError at mock time.
const { calls, createGrpcTransport } = vi.hoisted(() => {
  const calls: RecordedCall[] = [];
  // Typed with Transport's own generics, exactly as tests/iam.test.ts's local recordingTransport
  // is — an object-literal method shorthand otherwise infers a narrower, non-generic signature.
  // Not `async`: neither method awaits anything, and @typescript-eslint/require-await treats an
  // async function with no await expression as an error (measured: `moon run ts:lint` reds on
  // exactly that rule).
  const transport: Transport = {
    unary<I extends DescMessage, O extends DescMessage>(
      method: DescMethodUnary<I, O>,
      _signal: AbortSignal | undefined,
      _timeoutMs: number | undefined,
      _header: HeaderParam,
      input: MessageInitShape<I>,
      contextValues: ContextValues | undefined,
    ): Promise<UnaryResponse<I, O>> {
      calls.push({ method, input, contextValues });
      return Promise.resolve({
        stream: false,
        message: {},
        header: new Headers(),
        trailer: new Headers(),
      } as unknown as UnaryResponse<I, O>);
    },
    stream<I extends DescMessage, O extends DescMessage>(
      method: DescMethodStreaming<I, O>,
      _signal: AbortSignal | undefined,
      _timeoutMs: number | undefined,
      _header: HeaderParam,
      input: AsyncIterable<MessageInitShape<I>>,
      contextValues: ContextValues | undefined,
    ): Promise<StreamResponse<I, O>> {
      calls.push({ method, input, contextValues });
      throw new Error('not used');
    },
  };
  return {
    calls,
    // Explicit call-signature type argument, not inferred from the implementation — see
    // tests/transport-wiring.test.ts:13-22 for why a zero-arg inference makes `.mock.calls[0]` a
    // zero-length tuple under vitest@5's Mock<T> typing.
    createGrpcTransport: vi.fn<(options: unknown) => Transport>(() => transport),
  };
});

vi.mock('@connectrpc/connect-node', async (importOriginal) => {
  // Spread the real module: transport.ts also imports Http2SessionManager from it, and a factory
  // returning only the spy would break the constructor call rather than the assertion.
  const actual = await importOriginal<typeof import('@connectrpc/connect-node')>();
  return { ...actual, createGrpcTransport };
});

const { disposeTransports } = await import('../src/transport.js');
const { createIamClient, ToolPolicyService } = await import('../src/iam.js');
const { ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } = await import('../src/iam/types.js');
const { ErrorReason, reasonFromWire } = await import('../src/errors.js');

afterEach(() => {
  disposeTransports();
  createGrpcTransport.mockClear();
  calls.length = 0;
});

const OPTIONS = { baseUrl: 'https://iam.invalid' };

describe('the SDK exports the tool policy surface', () => {
  it('the_tool_policy_client_reaches_get_tool_grant', async () => {
    await createIamClient(ToolPolicyService, OPTIONS, { bearer: 't' }).getToolGrant({ subject: { subject: { case: 'nodePrn', value: 'prn:x' } } });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.method.parent.typeName).toBe('paigasus.iam.v1.ToolPolicyService');
    expect(calls[0]?.method.name).toBe('GetToolGrant');
    expect(calls[0]?.method.output.typeName).toBe('paigasus.iam.v1.GetToolGrantResponse');
  });

  it('tool_policy_service_has_the_three_grant_rpcs', () => {
    const names = ToolPolicyService.methods.map((m) => m.name);
    expect(names).toContain('GetToolGrant');
    expect(names).toContain('PutToolGrant');
    expect(names).toContain('DeleteToolGrant');
  });

  it('the_grant_enums_are_guard_free', () => {
    expect(ToolGrantNameState.BLOCKED_ABOVE).toBe(2);
    expect(ToolGrantLevel.PROJECT).toBe(3);
    expect(ToolGrantEnforcement.LOG_ONLY).toBe(2);
  });

  it('reason_from_wire_resolves_the_grant_reasons', () => {
    expect(reasonFromWire('tool-grant-exceeds-parent')).toBe(ErrorReason.TOOL_GRANT_EXCEEDS_PARENT);
    expect(reasonFromWire('tool-policy-version-conflict')).toBe(ErrorReason.TOOL_POLICY_VERSION_CONFLICT);
    expect(reasonFromWire('nope')).toBeNull();
  });
});
