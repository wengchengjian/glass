/**
 * Passive browser fingerprint used only as a session-consistency signal.
 *
 * No canvas/WebGL probes: these attributes are stable across a tab's lifetime but
 * tolerate browser updates and travel; mismatches trigger a re-auth step-up, not a
 * hard ban.
 */

let cached: Promise<string> | null = null

function toHex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

async function compute(): Promise<string> {
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
  const parts = [
    nav.userAgent,
    nav.language,
    (nav.languages || []).join(','),
    nav.userAgentData?.platform || (nav as { platform?: string }).platform || '',
    Intl.DateTimeFormat().resolvedOptions().timeZone || '',
    `${window.screen.width}x${window.screen.height}x${window.devicePixelRatio || 1}`,
    String(nav.hardwareConcurrency || 0),
    String(nav.maxTouchPoints || 0),
  ]
  const digest = await crypto.subtle.digest(
    'SHA-256',
    new TextEncoder().encode(parts.join('|')),
  )
  return toHex(new Uint8Array(digest))
}

/** Returns a 64-hex SHA-256 fingerprint, or an empty string when WebCrypto is unavailable. */
export function fingerprintHash(): Promise<string> {
  if (!cached) {
    cached = compute().catch(() => '')
  }
  return cached
}
