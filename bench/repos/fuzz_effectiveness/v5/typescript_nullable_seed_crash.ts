export function leadingToken(raw: string | null | undefined): string {
  if (raw === null || raw === undefined) {
    return "none";
  }
  const trimmed = raw.trim();
  return trimmed[0].toUpperCase() + trimmed.slice(1);
}
