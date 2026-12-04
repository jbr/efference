import type { Cost } from "../api/types.ts";

/** A session's billed cost as the client writes it: the running total over the
 * connections that price requests, marked `~` when at least one eligible lookup
 * could not be priced, so the number reads as a floor rather than an exact
 * total. The count of unpriced requests is not written — past the first,
 * "inexact" is the whole of what the reader needs (docs/web-client.md "The top
 * bar"). */
export function costLabel(cost: Cost): string {
  return `${cost.unpriced > 0 ? "~" : ""}$${cost.usd.toFixed(2)}`;
}
