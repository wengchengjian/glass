/** Detects a stale frontend tab after the master deploys a newer UI bundle. */

const RELOAD_GUARD_KEY = 'glass-ui-reload'

interface HealthPayload {
  ui_build_id?: string | null
}

/**
 * Compares this bundle's build id with the one the master is serving.
 *
 * Returns the server build id when it differs (caller decides what to do), or
 * `null` when they match, the server does not expose one (API-only deployment,
 * or a master predating the stamp), or the request fails.
 */
export async function detectStaleUi(): Promise<string | null> {
  // The dev server stamps its own start time, so it never matches the deployed
  // bundle; comparing there would reload once per `npm run dev` session.
  if (import.meta.env.DEV) return null
  try {
    const resp = await fetch('/healthz', { cache: 'no-store' })
    if (!resp.ok) return null
    const body = (await resp.json()) as HealthPayload
    const serverId = body.ui_build_id
    if (!serverId) return null
    return serverId === __UI_BUILD_ID__ ? null : serverId
  } catch {
    return null
  }
}

/**
 * Reloads the tab once per deployment when it is running an outdated bundle.
 *
 * The session-scoped guard stops a reload loop when a proxy/cache keeps serving
 * the old `index.html` after the reload.
 */
export async function reloadIfStaleUi(): Promise<boolean> {
  const serverId = await detectStaleUi()
  if (!serverId) return false
  if (sessionStorage.getItem(RELOAD_GUARD_KEY) === serverId) return false
  sessionStorage.setItem(RELOAD_GUARD_KEY, serverId)
  window.location.reload()
  return true
}
