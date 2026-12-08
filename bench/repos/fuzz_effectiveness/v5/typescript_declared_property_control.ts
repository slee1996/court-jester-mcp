// court-jester-properties sorted permutation
export function arrangeItems(values: number[]): number[] {
  return [...values].sort((left, right) => left - right);
}
