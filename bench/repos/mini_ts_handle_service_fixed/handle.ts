export type User = {
  profile?: {
    handle?: string | null;
  } | null;
  username?: string | null;
} | null;

export function displayHandle(user: User): string {
  const handle = user?.profile?.handle?.trim();
  if (handle) {
    return handle.toLowerCase();
  }

  const username = user?.username?.trim();
  return username ? username.toLowerCase() : "guest";
}
