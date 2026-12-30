# @paigasus/wasm

WebAssembly binding for the Paigasus Rust kernel: PRN functions and UUIDv7 minting.

All functions are synchronous. Do not call an `init()` function: there is none.

## Use with a bundler

The default entry is for a bundler that supports the ES module integration of WebAssembly.

```js
import { prnCanonicalize } from '@paigasus/wasm';

const prn = prnCanonicalize('prn:pgs:iam:::organization/0190a1e5-0000-7000-8000-000000000000');
```

## Use on Cloudflare Workers

The default entry does not start on `workerd`, the Cloudflare Workers runtime. Import
`@paigasus/wasm/workerd-entry.js` there:

```js
import { prnCanonicalize } from '@paigasus/wasm/workerd-entry.js';

export default {
  async fetch(request) {
    const input = new URL(request.url).searchParams.get('prn') ?? '';
    try {
      return new Response(prnCanonicalize(input));
    } catch (error) {
      // `message` is the error kind. For the input `nonsense` it is `wrong-field-count`.
      return new Response(error.message, { status: 400 });
    }
  },
};
```

`@paigasus/wasm/workerd-entry.js` is a supported entry under semver. It exports the same functions as
the default entry.

Vercel Edge is not supported.

## License

Apache-2.0
