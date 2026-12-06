const DEVICE_ID_KEY = 'glass-device-id'

/** Returns this browser's stable device id, generating a 32-hex id on first use. */
export function currentDeviceId(): string {
  try {
    const stored = localStorage.getItem(DEVICE_ID_KEY)
    if (stored && /^[0-9a-f]{32}$/.test(stored)) return stored
  } catch {
    /* storage unavailable */
  }
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  const id = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
  try {
    localStorage.setItem(DEVICE_ID_KEY, id)
  } catch {
    /* storage unavailable */
  }
  return id
}

/** Short human-readable default label for the current browser. */
export function defaultDeviceLabel(): string {
  const ua = navigator.userAgent
  const browser = /Edg\//.test(ua)
    ? 'Edge'
    : /Chrome\//.test(ua)
      ? 'Chrome'
      : /Firefox\//.test(ua)
        ? 'Firefox'
        : /Safari\//.test(ua)
          ? 'Safari'
          : '浏览器'
  const platform = /Windows/.test(ua)
    ? 'Windows'
    : /Mac OS X/.test(ua)
      ? 'macOS'
      : /Android/.test(ua)
        ? 'Android'
        : /iPhone|iPad/.test(ua)
          ? 'iOS'
          : /Linux/.test(ua)
            ? 'Linux'
            : ''
  return platform ? `${browser} · ${platform}` : browser
}
