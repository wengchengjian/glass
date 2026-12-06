export interface ReauthRequest {
  scope: string
  title: string
}

interface PendingReauth extends ReauthRequest {
  resolve: (token: string) => void
  reject: (error: Error) => void
}

let pending: PendingReauth | null = null
const listeners = new Set<() => void>()

function emit(): void {
  for (const listener of listeners) listener()
}

/** Asks the user for TOTP/password and resolves with a 5-minute single-use grant. */
export function requestReauth(scope: string, title = '再次验证'): Promise<string> {
  if (pending) {
    pending.reject(new Error('新的验证请求已取代旧请求'))
  }
  return new Promise((resolve, reject) => {
    pending = { scope, title, resolve, reject }
    emit()
  })
}

export function pendingReauth(): ReauthRequest | null {
  return pending ? { scope: pending.scope, title: pending.title } : null
}

export function completeReauth(token: string): void {
  const request = pending
  pending = null
  emit()
  request?.resolve(token)
}

export function cancelReauth(): void {
  const request = pending
  pending = null
  emit()
  request?.reject(new Error('已取消'))
}

export function subscribeReauth(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}
