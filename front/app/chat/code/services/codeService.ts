import { api } from '@/core/api'
import { isAxiosError } from 'axios'
import type { CodeRecovery, CodeSession, CodeWorkspace, EditorMode, RepositoryCandidates } from '../types'

const editorCheckTimeoutMs = 90_000

export function codeErrorTranslationKey(error: unknown): string {
  if (!isAxiosError<{ detail?: unknown }>(error)) return 'code.error'
  const { response } = error
  if (!response) return 'code.networkError'
  switch (response.data?.detail) {
    case 'code_console_unreachable': return 'code.consoleUnreachable'
    case 'code_directory_not_repository': return 'code.directoryNotRepository'
    case 'code_discovery_forbidden': return 'code.discoveryForbidden'
    case 'code_editor_busy': return 'code.editorBusy'
    case 'code_editor_credentials_rejected': return 'code.editorCredentialsRejected'
    case 'code_editor_embedded_unreachable': return 'code.editorEmbeddedUnreachable'
    case 'code_editor_external_unreachable': return 'code.editorExternalUnreachable'
    case 'code_editor_origin_invalid': return 'code.editorOriginInvalid'
    case 'code_editor_profile_conflict': return 'code.editorProfileConflict'
    case 'code_editor_profile_limit': return 'code.editorProfileLimit'
    case 'code_editor_start_failed': return 'code.editorStartFailed'
    case 'code_editor_updating': return 'code.editorUpdating'
    case 'code_runtime_not_configured': return 'code.runtimeNotConfigured'
  }
  if (response.status === 401) return 'code.sessionRequired'
  if (response.status === 403 || response.status === 404 || response.status === 410) return 'code.repositoryAccess'
  return 'code.error'
}

export const codeService = {
  async discover(room: string, signal?: AbortSignal): Promise<RepositoryCandidates> { return (await api.get<RepositoryCandidates>(`/chat/rooms/${room}/repositories`, { signal })).data },
  async register(room: string, path: string): Promise<CodeWorkspace> { return (await api.post<CodeWorkspace>(`/chat/rooms/${room}/repositories`, undefined, { params: { uri: `console://${path.split('/').map(encodeURIComponent).join('/')}/` } })).data },
  async list(room: string): Promise<CodeWorkspace[]> { return (await api.get<CodeWorkspace[]>(`/code/rooms/${room}`)).data },
  async open(id: string, mode?: EditorMode): Promise<CodeSession> { return (await api.post<CodeSession>(`/code/workspaces/${id}/sessions`, { mode })).data },
  async touch(id: string, signal?: AbortSignal): Promise<CodeWorkspace> { return (await api.post<{ workspace: CodeWorkspace }>(`/code/sessions/${id}/heartbeat`, undefined, { signal, timeout: editorCheckTimeoutMs })).data.workspace },
  async resume(id: string, automatic?: { signal: AbortSignal }): Promise<CodeRecovery> {
    const options = automatic ? { signal: automatic.signal, timeout: editorCheckTimeoutMs, params: { automatic: true } } : undefined
    return (await api.post<CodeRecovery>(`/code/sessions/${id}/resume`, undefined, options)).data
  },
  async navigate(id: string, file?: string, view = 'changes'): Promise<void> { await api.post(`/code/sessions/${id}/navigate`, { file, view }) },
}
