export type PressureBand = "idle" | "normal" | "elevated" | "saturated";

export interface GrantDecision {
  granted: boolean;
  remaining: number;
  band: PressureBand;
}

export function pruneWindow(
  timestampsMs: number[],
  nowMs: number,
  windowMs: number,
): number[] {
  if (!Number.isFinite(nowMs) || !Number.isFinite(windowMs) || windowMs <= 0) {
    return [];
  }
  const cutoff = nowMs - windowMs;
  const active: number[] = [];
  for (const ts of timestampsMs) {
    if (!Number.isFinite(ts)) {
      continue;
    }
    if (ts >= cutoff && ts <= nowMs) {
      active.push(ts);
    }
  }
  return active;
}

export function availableAllowance(
  timestampsMs: number[],
  nowMs: number,
  windowMs: number,
  limit: number,
): number {
  if (!Number.isFinite(limit) || limit <= 0) {
    return 0;
  }
  const activeCount = pruneWindow(timestampsMs, nowMs, windowMs).length;
  return Math.max(0, Math.floor(limit) - activeCount);
}

export function classifyPressure(used: number, limit: number): PressureBand {
  const safeUsed = Number.isFinite(used) ? Math.max(0, used) : 0;
  const ratio = safeUsed / limit;
  if (ratio >= 1.0) {
    return "saturated";
  }
  if (ratio > 0.75) {
    return "elevated";
  }
  if (safeUsed === 0) {
    return "idle";
  }
  return "normal";
}

export function evaluateGrant(
  timestampsMs: number[],
  nowMs: number,
  windowMs: number,
  limit: number,
  cost: number,
): GrantDecision {
  const safeLimit = Number.isFinite(limit) ? Math.max(0, Math.floor(limit)) : 0;
  const safeCost = Number.isFinite(cost) ? Math.max(0, Math.floor(cost)) : 0;
  const activeCount = pruneWindow(timestampsMs, nowMs, windowMs).length;
  const free = Math.max(0, safeLimit - activeCount);
  if (safeLimit === 0 || safeCost > free) {
    return {
      granted: false,
      remaining: free,
      band: classifyPressure(activeCount, safeLimit),
    };
  }
  const nextUsed = activeCount + safeCost;
  return {
    granted: true,
    remaining: safeLimit - nextUsed,
    band: classifyPressure(nextUsed, safeLimit),
  };
}

export function combineAllowances(allowances: number[]): number {
  let total = 0;
  for (const value of allowances) {
    if (Number.isFinite(value) && value > 0) {
      total += Math.floor(value);
    }
  }
  return total;
}
