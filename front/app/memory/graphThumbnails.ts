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
}

type Mode = 'cache' | 'generate' | 'poll'
type Load = (node: MemoryGraphNode, signal: AbortSignal, mode: Mode) => Promise<Blob | null | 'pending'>
interface Job extends GraphThumbnailCandidate {
  mode: Mode
  request?: AbortController
  timer?: ReturnType<typeof setTimeout>
  polls: number
  done: boolean
}

export class GraphThumbnails {
  private cache = new Map<string, CachedThumbnail>()
  private pending = new Map<string, AbortController>()
  private jobs = new Map<string, Job>()
  private cacheBytes = 0

  constructor(private readonly changed: () => void, private readonly maxEntries = 64) {}

  url(key: string): string | null { return this.cache.get(key)?.url ?? null }
  aspect(key: string): number { return this.cache.get(key)?.aspect ?? 1 }

  update(candidates: GraphThumbnailCandidate[], load: Load): void {
    const next = new Map<string, Job>()
    for (const candidate of candidates) {
      const { key } = candidate
      if (this.cache.has(key) || this.pending.has(key)) continue
      // Legacy attachment lookups enrich the job without changing graph geometry or keys.
      next.set(key, this.jobs.get(key) ?? { key, node: { ...candidate.node }, mode: 'cache', polls: 0, done: false })
    }
    for (const [key, job] of this.jobs) {
      if (next.has(key)) continue
      // Let an active render populate the server cache even when the camera moves.
      if (job.mode === 'generate' && job.node.node_kind !== 'attachment' && job.request && !job.done) next.set(key, job)
      else this.stop(job)
    }
    this.jobs = next
    this.pump(load)
  }

  private stop(job: Job): void {
    job.done = true
    clearTimeout(job.timer)
    job.request?.abort()
  }

  // Reserve capacity for cache hits while a slow file is being rendered.
  private pump(load: Load): void {
    const jobs = [...this.jobs.values()]
    let active = jobs.filter(job => job.request).length
    let generating = jobs.some(job => job.request && job.mode === 'generate')
    // Attachment requests return before rendering finishes. Keep the shared
    // server queue below its 32-job limit even in a dense directory.
    const pendingAttachments = jobs.filter(job => job.mode === 'poll' && !job.done).length
    for (const job of jobs) {
      if (active >= 2) break
      if (job.done || job.request || job.timer !== undefined) continue
      if (job.mode === 'generate') {
        if (generating || (job.node.node_kind === 'attachment' && pendingAttachments >= 4)) continue
        generating = true
      }
      active++
      job.request = new AbortController()
      void this.run(job, load, job.request.signal)
    }
  }

  private async run(job: Job, load: Load, signal: AbortSignal): Promise<void> {
    try {
      const result = await load(job.node, signal, job.mode)
      if (signal.aborted) return
      if (result === null && job.mode === 'cache') {
        job.mode = 'generate'
      } else if (result === 'pending' && job.polls < 20) {
        // Release both queue slots between checks. The renderer times out after 130s.
        job.mode = 'poll'
        job.timer = setTimeout(() => {
          job.timer = undefined
          this.pump(load)
        }, Math.min(8000, 500 * 2 ** job.polls++))
      } else {
        job.done = true
        if (result && result !== 'pending') this.decode(job.key, result)
      }
    } catch {
      job.done = true
    } finally {
      job.request = undefined
      if (this.jobs.get(job.key) === job) this.pump(load)
    }
  }

  accept(key: string, blob: Blob): void {
    const job = this.jobs.get(key)
    if (job) this.stop(job)
    this.decode(key, blob)
  }

  private decode(key: string, blob: Blob): void {
    if (blob.size <= 0 || blob.size > MAX_THUMBNAIL_BYTES || !blob.type.startsWith('image/')) return
    this.pending.get(key)?.abort()
    const controller = new AbortController()
    this.pending.set(key, controller)
    void this.store(blob, key, controller).catch(() => undefined).finally(() => {
      if (this.pending.get(key) === controller) this.pending.delete(key)
    })
  }

  clear(): void {
    for (const job of this.jobs.values()) this.stop(job)
    this.jobs.clear()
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
    try {
      aspect = bitmap.width / bitmap.height
      if (bitmap.width > 320 || bitmap.height > 320) throw new Error('Thumbnail exceeds shared dimensions')
      bytes = blob.size + bitmap.width * bitmap.height * 4
    } finally { bitmap.close() }
    if (controller.signal.aborted) return
    this.evict(key)
    // Include the decoded RGBA surface, not just the compressed transfer size.
    this.cache.set(key, { url: URL.createObjectURL(blob), bytes, aspect })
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
