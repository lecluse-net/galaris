interface ProjectAttachments {
  uri(value: string): string | null
  reference(uri: string): { id: number; project: boolean } | null
  load(): Promise<{
    project(id: number, signal: AbortSignal): Promise<{ id: number; label: string }>
    get(id: number, signal: AbortSignal): Promise<{ id: number; title: string }>
    attachmentSource(file: string, signal: AbortSignal): Promise<{
      id: string; name: string; task_id: number; media_type: string; size_bytes: number
    } | null>
    attachment(task: number, file: string, signal?: AbortSignal): Promise<Blob>
  }>
}

export let projects: ProjectAttachments
export function configureProjectAttachments(provider: ProjectAttachments) {
  projects = provider
}
