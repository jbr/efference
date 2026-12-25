// The vm pool (vitest.config.ts) gives a jsdom test file a context holding jsdom's
// globals, without Node's web streams, which a browser has. The ones named here are
// added where they are missing, as none is in a node-environment file.

import * as streams from "node:stream/web";

const names = [
  "ByteLengthQueuingStrategy",
  "CompressionStream",
  "CountQueuingStrategy",
  "DecompressionStream",
  "ReadableByteStreamController",
  "ReadableStream",
  "ReadableStreamBYOBReader",
  "ReadableStreamBYOBRequest",
  "ReadableStreamDefaultController",
  "ReadableStreamDefaultReader",
  "TextDecoderStream",
  "TextEncoderStream",
  "TransformStream",
  "TransformStreamDefaultController",
  "WritableStream",
  "WritableStreamDefaultController",
  "WritableStreamDefaultWriter",
] as const;

for (const name of names) {
  if (!(name in globalThis))
    Object.assign(globalThis, { [name]: streams[name] });
}
