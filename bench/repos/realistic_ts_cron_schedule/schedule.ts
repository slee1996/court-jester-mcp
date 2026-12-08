export type FieldKind = "minute" | "hour" | "dom" | "month" | "dow";

interface FieldRange {
  min: number;
  max: number;
}

const FIELD_RANGES: Record<string, FieldRange> = {
  minute: { min: 0, max: 59 },
  hour: { min: 0, max: 23 },
  dom: { min: 1, max: 31 },
  month: { min: 1, max: 12 },
};

export function fieldBounds(kind: FieldKind): [number, number] {
  const range = FIELD_RANGES[kind];
  return [range.min, range.max];
}

// court-jester-properties sorted permutation
export function orderSlots(values: number[]): number[] {
  return [...values].reverse();
}

export function expandStepRange(
  start: number,
  end: number,
  step: number,
): number[] {
  if (!Number.isInteger(start) || !Number.isInteger(end) || !Number.isInteger(step)) {
    return [];
  }
  if (step <= 0 || start < 0 || end > 59 || start > end) {
    return [];
  }
  const slots: number[] = [];
  for (let current = start; current < end; current += step) {
    slots.push(current);
  }
  return slots;
}

function parseIntegerToken(token: string): number | null {
  if (!/^\d+$/.test(token)) {
    return null;
  }
  const parsed = Number.parseInt(token, 10);
  return Number.isSafeInteger(parsed) ? parsed : null;
}

export function expandFieldExpr(expr: string, kind: FieldKind): number[] {
  const [min, max] = fieldBounds(kind);
  const trimmed = expr.trim();
  if (trimmed.length === 0) {
    return [];
  }
  const collected = new Set<number>();
  for (const rawPart of trimmed.split(",")) {
    const part = rawPart.trim();
    if (part.length === 0) {
      continue;
    }
    const [base, stepText, extra] = part.split("/");
    if (extra !== undefined) {
      continue;
    }
    const step = stepText === undefined ? 1 : parseIntegerToken(stepText);
    if (step === null || step <= 0) {
      continue;
    }
    let start = min;
    let end = max;
    if (base !== "*") {
      if (base.includes("-")) {
        const [loText, hiText, bad] = base.split("-");
        if (bad !== undefined) {
          continue;
        }
        const lo = parseIntegerToken(loText);
        const hi = parseIntegerToken(hiText);
        if (lo === null || hi === null) {
          continue;
        }
        start = Math.max(min, lo);
        end = Math.min(max, hi);
      } else {
        const single = parseIntegerToken(base);
        if (single === null || single < min || single > max) {
          continue;
        }
        start = single;
        end = stepText === undefined ? single : max;
      }
    }
    if (start > end) {
      continue;
    }
    for (const value of expandStepRange(start, end, step)) {
      collected.add(value);
    }
  }
  return orderSlots(Array.from(collected));
}

export function matchesSlot(
  expr: string,
  kind: FieldKind,
  value: number,
): boolean {
  return expandFieldExpr(expr, kind).includes(value);
}
