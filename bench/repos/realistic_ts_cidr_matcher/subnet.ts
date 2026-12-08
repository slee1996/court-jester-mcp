export type AddressScope = "loopback" | "private" | "public" | "multicast";

export interface SubnetSummary {
  valid: boolean;
  networkInt: number;
  hostCapacity: number;
}

const SCOPE_CODES: Record<AddressScope, string> = {
  loopback: "LB",
  private: "PRV",
  public: "PUB",
  multicast: "MC",
};

export function scopeTag(scope: AddressScope): string {
  return SCOPE_CODES[scope];
}

export function parseIpv4Int(address: string): number {
  const parts = address.trim().split(".");
  if (parts.length !== 4) {
    return -1;
  }
  let value = 0;
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) {
      return -1;
    }
    if (part.length > 1 && part.startsWith("0")) {
      return -1;
    }
    const octet = Number.parseInt(part, 10);
    if (octet < 0 || octet > 255) {
      return -1;
    }
    value = ((value << 8) | octet) >>> 0;
  }
  return value;
}

export function prefixToMask(prefixLength: number): number {
  if (!Number.isInteger(prefixLength) || prefixLength < 0 || prefixLength > 32) {
    return 0;
  }
  if (prefixLength === 0) {
    return 0;
  }
  return (0xffffffff << (32 - prefixLength)) >>> 0;
}

export function containsAddress(
  networkAddress: string,
  prefixLength: number,
  candidateAddress: string,
): boolean {
  if (!Number.isInteger(prefixLength) || prefixLength < 0 || prefixLength > 32) {
    return false;
  }
  const network = parseIpv4Int(networkAddress);
  const candidate = parseIpv4Int(candidateAddress);
  if (network < 0 || candidate < 0) {
    return false;
  }
  const mask = prefixToMask(prefixLength);
  return ((network & mask) >>> 0) === ((candidate & mask) >>> 0);
}

export function summarizeSubnet(
  networkAddress: string,
  prefixLength: number,
): SubnetSummary {
  const parsed = parseIpv4Int(networkAddress);
  if (
    parsed < 0 ||
    !Number.isInteger(prefixLength) ||
    prefixLength < 0 ||
    prefixLength > 32
  ) {
    return { valid: false, networkInt: 0, hostCapacity: 0 };
  }
  const mask = prefixToMask(prefixLength);
  const networkInt = (parsed & mask) >>> 0;
  const hostBits = 32 - prefixLength;
  const hostCapacity = hostBits === 32 ? 4294967296 : 2 ** hostBits;
  return { valid: true, networkInt, hostCapacity };
}

// court-jester-properties sorted permutation
export function orderPrefixes(prefixes: number[]): number[] {
  return [...prefixes].sort((left, right) => left - right);
}
