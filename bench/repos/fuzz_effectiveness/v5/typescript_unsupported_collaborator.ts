import type { Readable } from "node:stream";

export function describeStreamEncoding(stream: Readable): string {
  return stream.readableEncoding ?? "binary";
}
