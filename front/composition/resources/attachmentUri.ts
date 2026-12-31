import { canonicalRichLink } from '@/core/util'
import { canonicalResourceLink, providerImageReference } from '@/core/util/facade'
import { projects } from './projectAttachments'
import { fileBrowserService, type FileEntry, type PendingResource } from '@/app/file_share/interface'

export type AttachmentEntry = FileEntry & { load?: PendingResource['load'] }

export function attachmentUri(input: string): string | null {
  const value = input.trim()
  const uri = projects.uri(value) ?? providerImageReference(value)?.uri ?? canonicalRichLink(value)
  if (!uri || uri.endsWith('/') || new TextEncoder().encode(uri).length > 4096) return null
  return canonicalResourceLink(uri) ? uri : null
}

export function pendingResource(entry: AttachmentEntry, agentId: number | null): PendingResource {
  return { uri: entry.uri, name: String(entry.metadata?.label ?? entry.name), agentId,
    mediaType: entry.media_type, size: entry.size, load: entry.load }
}

export type AttachmentFile = { name: string; size: number | null; load: (signal: AbortSignal) => Promise<File> }

// A mail attachment needs a snapshot of the file, never a project link or a collection.
export function attachmentFile(entry: AttachmentEntry, agentId: number | null): AttachmentFile | null {
  if (entry.is_collection || (!entry.load && agentId === null)) return null
  return {
    name: entry.name, size: entry.size,
    async load(signal) {
      const blob = entry.load ? await entry.load(signal)
        : await fileBrowserService.content(agentId!, entry.uri, false, signal, true)
      return new File([blob], entry.name, { type: entry.media_type || blob.type })
    },
  }
}

export async function resolveAttachment(uri: string, agentId: number | null, signal: AbortSignal, canReadProjects: boolean): Promise<AttachmentEntry | null> {
  const reference = projects.reference(uri)
  if (canReadProjects && reference) {
    const projectService = await projects.load()
    const target = reference.project ? await projectService.project(reference.id, signal) : await projectService.get(reference.id, signal)
    if (target.id !== reference.id) return null
    return { uri, name: 'title' in target ? target.title : target.label, is_collection: false, size: null, media_type: '', capabilities: ['read'] }
  }
  if (canReadProjects && uri.startsWith('file://')) {
    const projectService = await projects.load()
    const source = await projectService.attachmentSource(uri.slice(7), signal)
    if (source && 'file://' + source.id === uri) {
      return { uri, name: source.name, media_type: source.media_type, size: source.size_bytes, is_collection: false, capabilities: ['read'],
        load: signal => projectService.attachment(source.task_id, source.id, signal).then(blob => blob.slice(0, blob.size, source.media_type)) }
    }
  }
  if (agentId === null) return null
  const entry = await fileBrowserService.info(agentId, uri, signal)
  return entry.uri === uri && !entry.is_collection && entry.name ? entry : null
}
