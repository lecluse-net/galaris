interface StoredImage {
  group: string
  scope: string
  key: string
  session: string
  version?: string
  blob: Blob
  savedAt: number
}

interface Usage { session: string; count: number; bytes: number }

const storeName = 'images'
const usageName = 'usage'
const maxEntries = 512
const maxBytes = 64 * 1024 * 1024
let database: Promise<IDBDatabase> | undefined
let missedWrite = false

function openDatabase(): Promise<IDBDatabase> {
  if (database) return database
  const request = indexedDB.open('galaris-session-images', 2)
  database = new Promise<IDBDatabase>((resolve, reject) => {
    let blocked = false
    // Only the first opener behind a v1 tab gets a blocked event. Later tabs queue silently.
    const skip = () => { blocked = true; reject(new Error('Avatar cache unavailable')) }
    const timeout = setTimeout(skip, 1_000)
    request.onblocked = skip
    request.onupgradeneeded = ({ oldVersion }) => {
      const images = oldVersion ? request.transaction!.objectStore(storeName)
        : request.result.createObjectStore(storeName, { keyPath: ['scope', 'key'] })
      images.createIndex('oldest', 'savedAt')
      images.createIndex('group', ['group', 'key'])
      const usage = request.result.createObjectStore(usageName)
      if (!oldVersion) return
      // Cache invalidations may have been skipped while an old tab blocked the upgrade.
      if (blocked) { images.clear(); return }
      const previous: IDBRequest<StoredImage[]> = images.getAll()
      previous.onsuccess = () => {
        const all = previous.result
        if (all[0]) usage.put({ session: all[0].session, count: all.length,
          bytes: all.reduce((sum, image) => sum + image.blob.size, 0) }, 'current')
      }
    }
    request.onsuccess = () => {
      const db = request.result
      db.onversionchange = () => { db.close(); database = undefined }
      db.onclose = () => { database = undefined }
      const ready = () => {
        clearTimeout(timeout)
        if (blocked) database = Promise.resolve(db)
        resolve(db)
      }
      if (!missedWrite) return ready()
      // A late open of an existing v2 database skips migration. Never reuse missed invalidations.
      const purge = db.transaction([storeName, usageName], 'readwrite')
      purge.objectStore(storeName).clear()
      purge.objectStore(usageName).clear()
      purge.oncomplete = () => { missedWrite = false; ready() }
      purge.onabort = () => { clearTimeout(timeout); db.close(); database = undefined; reject(purge.error) }
    }
    request.onerror = () => { clearTimeout(timeout); database = undefined; reject(request.error) }
  })
  return database
}

async function transaction<T>(
  action: 'read' | 'save' | 'purge', operation: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T | undefined> {
  let connection: IDBDatabase | undefined
  try {
    const db = await openDatabase()
    connection = db
    const current = database
    return await new Promise<T | undefined>((resolve, reject) => {
      const tx = db.transaction([storeName, usageName], action === 'read' ? 'readonly' : 'readwrite')
      tx.onabort = () => reject(tx.error)
      const request = operation(tx.objectStore(storeName))
      tx.oncomplete = () => resolve(current === database ? request.result : undefined)
    })
  } catch {
    // The in-memory cache still works when storage is unavailable or full.
    if (!connection && action !== 'read') missedWrite = true
    if (connection && action === 'purge') {
      // Disallow queued reads of the old data and start empty on the next successful open.
      missedWrite = true
      connection.close()
      database = undefined
    }
    return undefined
  }
}

export function readStoredImage(scope: string, key: string): Promise<StoredImage | undefined> {
  return transaction('read', store => store.get([scope, key]))
}

// Keep totals and portraits in the same transaction, including replacement and eviction.
async function update(action: 'save' | 'purge', change: (images: IDBObjectStore, usage: Usage, commit: () => void) => void): Promise<void> {
  await transaction(action, images => {
    const totals = images.transaction.objectStore(usageName)
    const request: IDBRequest<Usage | undefined> = totals.get('current')
    request.onsuccess = () => {
      const usage = request.result ?? { session: '', count: 0, bytes: 0 }
      change(images, usage, () => totals.put(usage, 'current'))
    }
    return request
  })
}

function remove(store: IDBObjectStore, usage: Usage, image: StoredImage): void {
  store.delete([image.scope, image.key])
  usage.count--
  usage.bytes -= image.blob.size
}

export function discardStoredImage(image: StoredImage): Promise<void> {
  return update('purge', (store, usage, commit) => {
    if (usage.session !== image.session) return
    const request: IDBRequest<StoredImage | undefined> = store.get([image.scope, image.key])
    request.onsuccess = () => {
      const current = request.result
      if (current?.session === image.session && current.version === image.version && current.savedAt === image.savedAt) {
        remove(store, usage, current)
        commit()
      }
    }
  })
}

export async function saveStoredImage(image: Omit<StoredImage, 'savedAt'>, isCurrent: () => boolean, savedAt = Date.now()): Promise<void> {
  if (!image.blob.size || image.blob.size > maxBytes) return
  await update('save', (store, usage, commit) => {
    if (!isCurrent()) return
    if (usage.session !== image.session) {
      store.clear()
      usage.session = image.session
      usage.count = usage.bytes = 0
    }
    const save = () => {
      if (!isCurrent()) { store.transaction.abort(); return }
      store.put({ ...image, savedAt })
      usage.count++
      usage.bytes += image.blob.size
      commit()
    }
    const fits = () => usage.count < maxEntries && usage.bytes + image.blob.size <= maxBytes
    const request: IDBRequest<StoredImage | undefined> = store.get([image.scope, image.key])
    request.onsuccess = () => {
      if (request.result) remove(store, usage, request.result)
      if (fits()) return save()
      const oldest = store.index('oldest').openCursor()
      oldest.onsuccess = () => {
        const row = oldest.result
        if (!row) { store.transaction.abort(); return }
        remove(store, usage, row.value)
        if (fits()) save()
        else row.continue()
      }
    }
  })
}

export function removeStoredImages(session: string, target?: { group: string; key: string }): Promise<void> {
  return update('purge', (store, usage, commit) => {
    if (usage.session !== session) return
    if (!target) {
      store.clear()
      usage.count = usage.bytes = 0
      commit()
      return
    }
    const request: IDBRequest<StoredImage[]> = store.index('group').getAll([target.group, target.key])
    request.onsuccess = () => {
      for (const entry of request.result) remove(store, usage, entry)
      commit()
    }
  })
}
