// SPDX-License-Identifier: Apache-2.0
// Hand-written (SMA-432): `generate-wasm` does not write this file. It is the entry for `workerd`,
// where a `.wasm` import gives a `WebAssembly.Module` and not the instance exports.
import * as bg from './paigasus_wasm_bg.js';
import module from './paigasus_wasm_bg.wasm';

const instance = new WebAssembly.Instance(module, { './paigasus_wasm_bg.js': bg });
bg.__wbg_set_wasm(instance.exports);
instance.exports.__wbindgen_start();

export {
  mintUuid7, prnBuild, prnCanonicalize, prnCedarEntityId, prnCedarEntityType, prnParseFields, sum,
} from './paigasus_wasm_bg.js';
