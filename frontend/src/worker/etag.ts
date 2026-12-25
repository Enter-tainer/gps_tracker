export function normalizeEtag(raw: string): string {
  return raw.trim().replace(/^W\//i, "").replace(/^"|"$/g, "");
}

export function formatHttpEtag(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith('"') && trimmed.endsWith('"')) return trimmed;
  if (/^W\/".*"$/i.test(trimmed)) return trimmed;
  return `"${normalizeEtag(trimmed)}"`;
}

export function etagsMatch(
  headerValue: string | null,
  currentHttpEtag: string | null
): boolean {
  if (!headerValue || !currentHttpEtag) return false;
  const trimmed = headerValue.trim();
  if (trimmed === "*") return true;
  const currentNorm = normalizeEtag(currentHttpEtag);
  return trimmed
    .split(",")
    .map((part) => normalizeEtag(part))
    .some((part) => part.length > 0 && part === currentNorm);
}

export async function computeBlobHttpEtag(bytes: Uint8Array): Promise<string> {
  const digest = await crypto.subtle.digest(
    "SHA-256",
    bytes as unknown as BufferSource
  );
  const hashBytes = new Uint8Array(digest);
  let hex = "";
  for (let i = 0; i < 16; i++) {
    hex += hashBytes[i].toString(16).padStart(2, "0");
  }
  return `"${hex}"`;
}
