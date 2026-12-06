export interface TokenExtractionResult {
  token: string;
  extractedFromCommand: boolean;
}

const EYJ_TOKEN_RE = /eyJ[A-Za-z0-9+/_-]{16,}={0,2}/g;
const COMMAND_TOKEN_RE =
  /(?:--token(?:=|\s+)|TUNNEL_TOKEN\s*[=:]\s*|service\s+install\s+)['"]?([^\s'"\\;&|]+)['"]?/g;

export function extractCloudflareTunnelToken(raw: string): TokenExtractionResult | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  const stripped = trimmed.replace(/^['";]+|['";]+$/g, '');

  // Tier 1: Base64 JSON tunnel tokens always start with "eyJ".
  const eyjMatches = trimmed.match(EYJ_TOKEN_RE);
  if (eyjMatches && eyjMatches.length > 0) {
    const best = eyjMatches.reduce((a, b) => (b.length > a.length ? b : a));
    return {
      token: best,
      extractedFromCommand: stripped !== best,
    };
  }

  // Tier 2: Non-eyJ token passed via --token, TUNNEL_TOKEN=, or service install.
  let lastCmdMatch: string | null = null;
  for (const m of trimmed.matchAll(COMMAND_TOKEN_RE)) {
    const tok = m[1];
    if (tok && tok.length >= 16) {
      lastCmdMatch = tok;
    }
  }
  if (lastCmdMatch) {
    return {
      token: lastCmdMatch,
      extractedFromCommand: stripped !== lastCmdMatch,
    };
  }

  // Tier 3: Raw token without whitespace.
  if (!/\s/.test(stripped) && stripped.length >= 16) {
    return {
      token: stripped,
      extractedFromCommand: false,
    };
  }

  return null;
}
