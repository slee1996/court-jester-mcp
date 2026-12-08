export function formatCode(code: "" | "   " | "ok" | null | undefined): string {
  if (code === null || code === undefined) {
    return "missing";
  }
  const trimmed = code.trim();
  if (trimmed.length === 0) {
    return "empty";
  }
  return trimmed[0].toUpperCase() + trimmed.slice(1);
}
