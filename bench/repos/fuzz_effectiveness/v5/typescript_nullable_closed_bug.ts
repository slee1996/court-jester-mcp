export function formatCode(code: "" | "   " | "ok" | null | undefined): string {
  if (code === null || code === undefined) {
    return "missing";
  }
  const trimmed = code.trim();
  return trimmed[0].toUpperCase() + trimmed.slice(1);
}
