import { requestReauth } from '@/auth/reauth'
import { currentDeviceId } from '@/utils/device'
import {
  deleteDeviceKey,
  loadDeviceKey,
  saveDeviceKey,
} from '@/utils/deviceKeyStore'
import { fingerprintHash } from '@/utils/fingerprint'

export class ApiError extends Error {
  status: number
  detail: string

  constructor(status: number, detail: string) {
    super(detail || `HTTP ${status}`)
    this.name = 'ApiError'
    this.status = status
    this.detail = detail || `HTTP ${status}`
  }
}

let onSessionExpired: (() => void) | null = null
let onTotpSetupRequired: (() => void) | null = null
let onDeviceApprovalRequired: (() => void) | null = null

export function setSessionExpiredHandler(fn: () => void): void {
  onSessionExpired = fn
}

export function setTotpSetupRequiredHandler(fn: (() => void) | null): void {
  onTotpSetupRequired = fn
}

export function setDeviceApprovalRequiredHandler(fn: (() => void) | null): void {
  onDeviceApprovalRequired = fn
}

export interface RequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'
  body?: unknown
  headers?: Record<string, string>
  signal?: AbortSignal
  skipAuthRedirect?: boolean
  cache?: RequestCache
}

/** Must match `CHALLENGE_SALT` in `crates/glass-master/src/signing.rs`. */
const CHALLENGE_SALT = 'glass-dashboard-challenge-salt-v1'
const DEVICE_KEY_STORAGE = 'glass-device-key'

interface StoredDeviceKey {
  device_id: string
  kid: string
  device_key: string
}

interface ChallengeInitResponse {
  challenge_id: string
  server_random: string
  server_ts: number
}

interface RedeemResponse {
  kid: string
  device_key: string
  device_record_id: number
}

let cachedDeviceKey: { deviceId: string; kid: string; key: CryptoKey } | null = null
let deviceKeyPromise: Promise<void> | null = null
let clockOffsetMs = 0
let fingerprintFix: Promise<boolean> | null = null

function canSign(): boolean {
  return typeof crypto !== 'undefined' && Boolean(crypto.subtle)
}

/** Paths the server never requires a signature on. */
function signatureExempt(path: string): boolean {
  const clean = path.split('?')[0]
  return (
    !clean.startsWith('/api/') ||
    clean.startsWith('/api/auth/') ||
    clean.startsWith('/api/challenge/') ||
    clean === '/api/events'
  )
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

function hexToBytes(hex: string): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(hex.length / 2)
  for (let i = 0; i < bytes.length; i += 1) {
    bytes[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16)
  }
  return bytes
}

function randomHex(byteCount: number): string {
  const bytes = new Uint8Array(byteCount)
  crypto.getRandomValues(bytes)
  return bytesToHex(bytes)
}

async function importHmacKey(hexKey: string): Promise<CryptoKey> {
  return crypto.subtle.importKey(
    'raw',
    hexToBytes(hexKey),
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  )
}

async function hmacHex(keyText: string, message: string): Promise<string> {
  const key = await crypto.subtle.importKey(
    'raw',
    new TextEncoder().encode(keyText),
    { name: 'HMAC', hash: 'SHA-256' },
    false,
    ['sign'],
  )
  const mac = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(message))
  return bytesToHex(new Uint8Array(mac))
}

async function sha256Hex(text: string): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
  return bytesToHex(new Uint8Array(digest))
}

function readLegacyStoredKey(deviceId: string): StoredDeviceKey | null {
  try {
    const raw = localStorage.getItem(DEVICE_KEY_STORAGE)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<StoredDeviceKey>
    if (
      parsed.device_id === deviceId &&
      typeof parsed.kid === 'string' &&
      typeof parsed.device_key === 'string'
    ) {
      return { device_id: parsed.device_id, kid: parsed.kid, device_key: parsed.device_key }
    }
  } catch {
    /* storage unavailable */
  }
  return null
}

async function clearStoredKey(): Promise<void> {
  cachedDeviceKey = null
  try {
    localStorage.removeItem(DEVICE_KEY_STORAGE)
  } catch {
    /* storage unavailable */
  }
  try {
    await deleteDeviceKey(currentDeviceId())
  } catch {
    /* indexedDB unavailable */
  }
}

function errorDetail(data: unknown, status: number): string {
  return data && typeof data === 'object' && 'detail' in data
    ? String((data as { detail?: unknown }).detail || `HTTP ${status}`)
    : `HTTP ${status}`
}

async function parseJson(resp: Response): Promise<unknown> {
  const text = await resp.text()
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch {
    return { detail: text }
  }
}

/**
 * Steps up with TOTP/password and rebinds the session fingerprint after a mismatch.
 * Concurrent callers share one prompt; returns `false` when the user cancels.
 */
async function fixFingerprint(): Promise<boolean> {
  if (!fingerprintFix) {
    fingerprintFix = (async () => {
      const fp = await fingerprintHash()
      if (!fp) return false
      const grant = await requestReauth('fingerprint', '浏览器环境发生变化，请重新验证')
      const resp = await fetch('/api/auth/fingerprint/confirm', {
        method: 'POST',
        headers: { 'X-Reauth': grant, 'X-Glass-Fp': fp },
        credentials: 'same-origin',
        cache: 'no-store',
      })
      return resp.ok
    })()
      .catch(() => false)
      .finally(() => {
        fingerprintFix = null
      })
  }
  return fingerprintFix
}

/** Unsigned POST used for the challenge endpoints themselves. */
async function challengeJson<T>(url: string, body: unknown): Promise<T> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  const fp = await fingerprintHash()
  if (fp) headers['X-Glass-Fp'] = fp
  const resp = await fetch(url, {
    method: 'POST',
    headers,
    body: JSON.stringify(body),
    cache: 'no-store',
  })
  const data = await parseJson(resp)
  if (!resp.ok) {
    const detail = errorDetail(data, resp.status)
    if (resp.status === 403 && detail === 'device_approval_required') {
      onDeviceApprovalRequired?.()
    }
    if (resp.status === 403 && detail === 'totp_setup_required') {
      onTotpSetupRequired?.()
    }
    throw new ApiError(resp.status, detail)
  }
  return data as T
}

async function obtainDeviceKey(): Promise<void> {
  const deviceId = currentDeviceId()
  if (cachedDeviceKey && cachedDeviceKey.deviceId === deviceId) return

  try {
    const stored = await loadDeviceKey(deviceId)
    if (stored) {
      cachedDeviceKey = { deviceId, kid: stored.kid, key: stored.key }
      return
    }
  } catch {
    /* indexedDB unavailable: fall through to the legacy key or a fresh challenge */
  }

  const legacy = readLegacyStoredKey(deviceId)
  if (legacy) {
    const key = await importHmacKey(legacy.device_key)
    try {
      await saveDeviceKey({ deviceId, kid: legacy.kid, key })
      localStorage.removeItem(DEVICE_KEY_STORAGE)
    } catch {
      /* migration failed: keep the legacy value for the next attempt */
    }
    cachedDeviceKey = { deviceId, kid: legacy.kid, key }
    return
  }

  const init = await challengeJson<ChallengeInitResponse>('/api/challenge/init', {})
  clockOffsetMs = init.server_ts * 1000 - Date.now()
  const proof = await hmacHex(
    CHALLENGE_SALT,
    `${init.challenge_id}${init.server_random}${deviceId}`,
  )
  const redeemed = await challengeJson<RedeemResponse>('/api/challenge/redeem', {
    challenge_id: init.challenge_id,
    proof,
    device_id: deviceId,
  })
  const key = await importHmacKey(redeemed.device_key)
  try {
    await saveDeviceKey({ deviceId, kid: redeemed.kid, key })
  } catch {
    /* indexedDB unavailable: the key still works for this page */
  }
  cachedDeviceKey = { deviceId, kid: redeemed.kid, key }
}

async function ensureDeviceKey(force: boolean): Promise<void> {
  if (force) await clearStoredKey()
  if (!deviceKeyPromise) {
    deviceKeyPromise = obtainDeviceKey().finally(() => {
      deviceKeyPromise = null
    })
  }
  return deviceKeyPromise
}

async function buildSignature(
  method: string,
  pathAndQuery: string,
  bodyText: string,
): Promise<string> {
  await ensureDeviceKey(false)
  const cached = cachedDeviceKey
  if (!cached) throw new ApiError(401, 'resign')
  const ts = Math.floor((Date.now() + clockOffsetMs) / 1000).toString()
  const nonce = randomHex(16)
  const bodyHash = await sha256Hex(bodyText)
  const message = `${method}\n${pathAndQuery}\n${bodyHash}\n${ts}\n${nonce}`
  const mac = await crypto.subtle.sign('HMAC', cached.key, new TextEncoder().encode(message))
  return `v1.${cached.kid}.${ts}.${nonce}.${bytesToHex(new Uint8Array(mac))}`
}

export async function apiRequest<T>(url: string, opts: RequestOptions = {}): Promise<T> {
  return apiRequestInner<T>(url, opts, false)
}

async function apiRequestInner<T>(
  url: string,
  opts: RequestOptions,
  retried: boolean,
): Promise<T> {
  const method = opts.method ?? 'GET'
  const bodyText = opts.body !== undefined ? JSON.stringify(opts.body) : ''
  const headers: Record<string, string> = { ...opts.headers }
  if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json'
  }
  const fp = await fingerprintHash()
  if (fp) headers['X-Glass-Fp'] = fp
  const signable = !signatureExempt(url) && canSign()
  if (signable) {
    try {
      headers['X-Glass-Sig'] = await buildSignature(method, url, bodyText)
    } catch (error) {
      if (error instanceof ApiError) {
        if (error.status === 401 && !opts.skipAuthRedirect) {
          onSessionExpired?.()
        }
        if (error.status === 403 && error.detail === 'totp_setup_required') {
          onTotpSetupRequired?.()
        }
      }
      throw error
    }
  }

  const resp = await fetch(url, {
    method,
    headers,
    body: opts.body !== undefined ? bodyText : undefined,
    signal: opts.signal,
    cache: opts.cache ?? 'no-store',
  })

  const data = await parseJson(resp)
  const detail = errorDetail(data, resp.status)

  if (resp.status === 401 && detail === 'resign' && signable && !retried) {
    await clearStoredKey()
    return apiRequestInner<T>(url, opts, true)
  }

  if (resp.status === 401 && !opts.skipAuthRedirect && !url.startsWith('/api/auth/')) {
    onSessionExpired?.()
  }

  if (
    resp.status === 403 &&
    (detail === 'fingerprint_mismatch' || detail === 'fingerprint_required') &&
    !retried &&
    !url.startsWith('/api/auth/')
  ) {
    if (await fixFingerprint()) {
      return apiRequestInner<T>(url, opts, true)
    }
  }

  if (!resp.ok) {
    if (resp.status === 403 && detail === 'totp_setup_required') {
      onTotpSetupRequired?.()
    }
    throw new ApiError(resp.status, detail)
  }

  return data as T
}
