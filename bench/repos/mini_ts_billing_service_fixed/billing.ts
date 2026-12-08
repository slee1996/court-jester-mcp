export type Order = {
  billing?: {
    country?: string | null;
  } | null;
} | null;

export function billingCountry(order: Order): string {
  const country = order?.billing?.country?.trim();
  return country ? country.toUpperCase() : "US";
}
