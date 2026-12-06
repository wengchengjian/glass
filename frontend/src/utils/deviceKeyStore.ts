/**
 * IndexedDB store for non-extractable HMAC keys.
 *
 * The raw key returned by the challenge redeem is imported with
 * `extractable: false`; only the CryptoKey handle is persisted, so page scripts
 * (including XSS) can use it in-page but cannot export the key material.
 */

const DB_NAME = 'glass-device-keys'
const STORE = 'keys'
const DB_VERSION = 1

export interface DeviceKeyRecord {
  deviceId: string
  kid: string
  key: CryptoKey
}

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === 'undefined') {
      reject(new Error('indexedDB unavailable'))
      return
    }
    const request = indexedDB.open(DB_NAME, DB_VERSION)
    request.onupgradeneeded = () => {
      const db = request.result
      if (!db.objectStoreNames.contains(STORE)) {
        db.createObjectStore(STORE, { keyPath: 'deviceId' })
      }
    }
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error ?? new Error('indexedDB open failed'))
  })
}

export async function loadDeviceKey(deviceId: string): Promise<DeviceKeyRecord | null> {
  const db = await openDb()
  try {
    return await new Promise((resolve, reject) => {
      const request = db.transaction(STORE, 'readonly').objectStore(STORE).get(deviceId)
      request.onsuccess = () => resolve((request.result as DeviceKeyRecord | undefined) ?? null)
      request.onerror = () => reject(request.error ?? new Error('indexedDB read failed'))
    })
  } finally {
    db.close()
  }
}

export async function saveDeviceKey(record: DeviceKeyRecord): Promise<void> {
  const db = await openDb()
  try {
    await new Promise<void>((resolve, reject) => {
      const request = db.transaction(STORE, 'readwrite').objectStore(STORE).put(record)
      request.onsuccess = () => resolve()
      request.onerror = () => reject(request.error ?? new Error('indexedDB write failed'))
    })
  } finally {
    db.close()
  }
}

export async function deleteDeviceKey(deviceId: string): Promise<void> {
  const db = await openDb()
  try {
    await new Promise<void>((resolve, reject) => {
      const request = db.transaction(STORE, 'readwrite').objectStore(STORE).delete(deviceId)
      request.onsuccess = () => resolve()
      request.onerror = () => reject(request.error ?? new Error('indexedDB delete failed'))
    })
  } finally {
    db.close()
  }
}
