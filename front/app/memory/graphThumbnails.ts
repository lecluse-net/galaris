import type { MemoryGraphNode } from './types'

export interface GraphThumbnailCandidate {
  node: MemoryGraphNode
  key: string
}

const MAX_THUMBNAIL_BYTES = 5 * 1024 * 1024
interface CachedThumbnail {
  url: string
  bytes: number
  aspect: number
  longestSide: number
}

/** Reuse previews already obtained by an open detail view. Graph navigation
 * itself never requests, generates or polls for resources. */
export class GraphThumbnails {
  private cache = new Map<string, CachedThumbnail>()
  private pending = new Map<string, AbortController>()
  private cacheBytes = 0

  constructor(private readonly changed: () => void, private readonly maxEntries = 64) {}

  url(key: string): string | null { return this.cache.get(key)?.url ?? null }
  aspect(key: string): number { return this.cache.get(key)?.aspect ?? 1 }
  longestSide(key: string): number { return this.cache.get(key)?.longestSide ?? 320 }

  accept(key: string, blob: Blob): void {
    if (blob.size <= 0 || blob.size > MAX_THUMBNAIL_BYTES || !blob.type.startsWith('image/')) return
    this.pending.get(key)?.abort()
    const controller = new AbortController()
    this.pending.set(key, controller)
    void this.store(blob, key, controller).catch(() => undefined).finally(() => {
      if (this.pending.get(key) === controller) this.pending.delete(key)
    })
  }

  clear(): void {
    for (const controller of this.pending.values()) controller.abort()
    this.pending.clear()
    for (const key of this.cache.keys()) this.evict(key)
  }

  private evict(key: string): void {
    const entry = this.cache.get(key)
    if (entry) { URL.revokeObjectURL(entry.url); this.cacheBytes -= entry.bytes }
    this.cache.delete(key)
  }

  private async store(blob: Blob, key: string, controller: AbortController): Promise<void> {
    const bitmap = await createImageBitmap(blob)
    let aspect: number
    let bytes: number
    let longestSide: number
    try {
      aspect = bitmap.width / bitmap.height
      longestSide = Math.max(bitmap.width, bitmap.height)
      if (bitmap.width > 320 || bitmap.height > 320) throw new Error('Thumbnail exceeds shared dimensions')
      bytes = blob.size + bitmap.width * bitmap.height * 4
    } finally { bitmap.close() }
    if (controller.signal.aborted) return
    this.evict(key)
    // Include the decoded RGBA surface, not just the compressed transfer size.
    this.cache.set(key, { url: URL.createObjectURL(blob), bytes, aspect, longestSide })
    this.cacheBytes += bytes
    const maxBytes = Math.max(8 * 1024 * 1024, this.maxEntries * 512 * 1024)
    while (this.cache.size > this.maxEntries || this.cacheBytes > maxBytes) {
      const oldest = this.cache.keys().next().value
      if (oldest === undefined) break
      this.evict(oldest)
    }
    this.changed()
  }
}
