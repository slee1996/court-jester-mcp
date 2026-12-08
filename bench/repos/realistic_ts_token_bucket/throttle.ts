export type ThrottleMode = "steady" | "burst" | "drain" | "halted";
export type BurstFactor = 1 | 2 | 4;

export interface BucketConfig {
  capacity: number;
  refillPerSec: number;
}

export interface BucketState {
  tokens: number;
  updatedAtMs: number;
}

export interface ConsumeOutcome {
  allowed: boolean;
  retryAfterMs: number;
  nextState: BucketState;
}

interface ModeProfile {
  multiplier: number;
  code: string;
}

const MODE_PROFILES: Record<string, ModeProfile> = {
  steady: { multiplier: 1.0, code: "STD" },
  burst: { multiplier: 1.5, code: "BST" },
  drain: { multiplier: 0.5, code: "DRN" },
};

export function resolveModeRate(
  mode: ThrottleMode,
  burstFactor: BurstFactor,
): string {
  const profile = MODE_PROFILES[mode];
  const effective = profile.multiplier * burstFactor;
  return `${profile.code}:${effective.toFixed(2)}`;
}

export function refillBucket(
  state: BucketState,
  config: BucketConfig,
  nowMs: number,
): BucketState {
  const safeCapacity = Math.max(0, config.capacity);
  const safeRate = Math.max(0, config.refillPerSec);
  const elapsedMs = nowMs - state.updatedAtMs;
  const accrued = (elapsedMs / 1000) * safeRate;
  const nextTokens = Math.min(safeCapacity, state.tokens + accrued);
  return {
    tokens: nextTokens,
    updatedAtMs: nowMs,
  };
}

export function consumeBucket(
  state: BucketState,
  config: BucketConfig,
  cost: number,
  nowMs: number,
): ConsumeOutcome {
  const refilled = refillBucket(state, config, nowMs);
  if (refilled.tokens >= cost) {
    return {
      allowed: true,
      retryAfterMs: 0,
      nextState: {
        tokens: refilled.tokens - cost,
        updatedAtMs: refilled.updatedAtMs,
      },
    };
  }
  const deficit = cost - refilled.tokens;
  const retryAfterMs = Math.ceil((deficit / config.refillPerSec) * 1000);
  return {
    allowed: false,
    retryAfterMs,
    nextState: refilled,
  };
}

export function estimateBurstWindowMs(config: BucketConfig): number {
  if (!Number.isFinite(config.capacity) || !Number.isFinite(config.refillPerSec)) {
    return 0;
  }
  if (config.capacity <= 0 || config.refillPerSec <= 0) {
    return 0;
  }
  return Math.ceil((config.capacity / config.refillPerSec) * 1000);
}
