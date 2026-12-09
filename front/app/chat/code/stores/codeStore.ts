import { defineStore } from 'pinia'
import { computed, ref, shallowRef } from 'vue'
import { isAxiosError } from 'axios'
import { codeService } from '../services/codeService'
import type { CodeRecovery, CodeSession, CodeWorkspace } from '../types'

export interface RetainedEditor {
  session: CodeSession; loaded: boolean; error: boolean; launchFailed?: boolean
  frameVersion?: number; pendingRecoveryUrl?: string; resumeUncertain?: boolean
}

function httpStatus(error: unknown): number | undefined {
  return isAxiosError(error) ? error.response?.status : undefined
}

function mayBeTransient(error: unknown): boolean {
  const status = httpStatus(error)
  return isAxiosError(error) && (status === undefined || status >= 500)
}

async function retryDelay(signal: AbortSignal): Promise<void> {
  await new Promise<void>(resolve => {
    const timer = setTimeout(finish, 3_000)
    function finish(): void {
      clearTimeout(timer)
      signal.removeEventListener('abort', finish)
      resolve()
    }
    signal.addEventListener('abort', finish, { once: true })
  })
  signal.throwIfAborted()
}

export const useCodeStore = defineStore('code-workspace', () => {
  const editors = ref<RetainedEditor[]>([])
  const activeId = ref<string | null>(null)
  const anchor = shallowRef<HTMLElement | null>(null)
  const active = computed(() => editors.value.find(item => item.session.workspace.id === activeId.value) ?? null)
  const pending = new Map<string, Promise<RetainedEditor>>()
  const recovering = new Set<string>()
  const checks = new Map<RetainedEditor, AbortController>()
  const rechecks = new WeakSet<RetainedEditor>()
  const attemptedResume = new WeakSet<RetainedEditor>()
  let generation = 0

  async function open(id: string, file?: string, view?: string): Promise<RetainedEditor> {
    const existing = editors.value.find(editor => editor.session.workspace.id === id)
    if (existing) {
      if (file !== undefined || view !== undefined) await codeService.navigate(existing.session.id, file, view)
      return existing
    }
    const inflight = pending.get(id)
    if (inflight) {
      const editor = await inflight
      if (file !== undefined || view !== undefined) await codeService.navigate(editor.session.id, file, view)
      return editor
    }
    const startedIn = generation
    const request = codeService.open(id).then(async session => {
      if (startedIn !== generation) throw new Error('Session changed')
      const editor = { session, loaded: false, error: false }
      editors.value.push(editor)
      try { if (file !== undefined || view !== undefined) await codeService.navigate(session.id, file, view) }
      catch { editor.error = true }
      if (startedIn !== generation) throw new Error('Session changed')
      return editor
    }).finally(() => pending.delete(id))
    pending.set(id, request)
    return await request
  }
  function hide(): void { activeId.value = null; anchor.value = null }
  function reset(): void {
    generation += 1
    for (const controller of checks.values()) controller.abort()
    checks.clear()
    hide(); editors.value = []; pending.clear(); recovering.clear()
  }
  function rememberRecovery(editor: RetainedEditor, recovery: CodeRecovery): void {
    if (recovery.restart_required && recovery.url) {
      editor.pendingRecoveryUrl = recovery.url
      editor.error = true
    }
  }
  function replaceFrame(editor: RetainedEditor): void {
    if (!editor.pendingRecoveryUrl) return
    editor.session.url = editor.pendingRecoveryUrl
    editor.pendingRecoveryUrl = undefined
    editor.frameVersion = (editor.frameVersion ?? 0) + 1
    editor.loaded = false
    editor.error = false
  }
  async function resumeEditor(editor: RetainedEditor, automatic?: { signal: AbortSignal }): Promise<CodeRecovery> {
    try {
      const recovery = await codeService.resume(editor.session.id, automatic)
      const uncertain = editor.resumeUncertain
      editor.resumeUncertain = false
      // The reply we lost may have reported a restart that the new reply no longer reports.
      return uncertain ? { ...recovery, restart_required: true } : recovery
    } catch (error) {
      // The server may have recovered and rotated the editor cookie before its
      // reply was lost. A bearer-token heartbeat cannot verify that cookie.
      if (mayBeTransient(error)) editor.resumeUncertain = true
      throw error
    }
  }
  async function recover(id: string, confirmed = false): Promise<void> {
    const editor = editors.value.find(item => item.session.workspace.id === id)
    if (!editor) return
    const startedIn = generation
    if (recovering.has(id) || (confirmed ? !editor.pendingRecoveryUrl : editor.loaded || !editor.launchFailed)) return
    checks.get(editor)?.abort()
    // Renew access to the same IDE. Never reload a loaded frame: it may hold
    // unsaved buffers even when its cookie or server lease has expired.
    if (editor.loaded) {
      recovering.add(id)
      try {
        let recovery
        let workspace
        if (editor.resumeUncertain) recovery = await resumeEditor(editor)
        else {
          try { workspace = await codeService.touch(editor.session.id) }
          catch (error) {
            if (httpStatus(error) !== 410) throw error
            recovery = await resumeEditor(editor)
          }
        }
        if (!editors.value.includes(editor)) return
        if (recovery) {
          workspace = recovery.workspace
          rememberRecovery(editor, recovery)
        }
        if (workspace?.id === id) editor.session.workspace = workspace
        replaceFrame(editor)
      } catch (error) {
        if (startedIn !== generation) return
        editor.error = true
        throw error
      }
      finally { if (startedIn === generation) recovering.delete(id) }
      return
    }
    recovering.add(id)
    try {
      const session = await codeService.open(id)
      if (startedIn !== generation || !editors.value.includes(editor)) return
      editor.session = session
      editor.launchFailed = false
      editor.error = false
    } finally { if (startedIn === generation) recovering.delete(id) }
  }
  async function touchWithRetry(editor: RetainedEditor, signal: AbortSignal): Promise<CodeWorkspace> {
    const touch = () => codeService.touch(editor.session.id, signal)
    try { return await touch() }
    catch (error) {
      if (signal.aborted || !mayBeTransient(error)) throw error
      await retryDelay(signal)
      return await touch()
    }
  }

  async function checkEditor(editor: RetainedEditor, recheck = false): Promise<void> {
    const id = editor.session.workspace.id
    if (checks.has(editor)) {
      if (recheck) rechecks.add(editor)
      return
    }
    if (recovering.has(id)) return
    const controller = new AbortController()
    const { signal } = controller
    checks.set(editor, controller)
    try {
      let workspace
      let leaseExpired = false
      try {
        workspace = await touchWithRetry(editor, signal)
        if (!signal.aborted && !editor.resumeUncertain) attemptedResume.delete(editor)
      }
      catch (error) {
        if (signal.aborted || httpStatus(error) !== 410) throw error
        leaseExpired = true
      }
      if (signal.aborted) return
      if ((leaseExpired || editor.resumeUncertain) && editor.loaded && !editor.pendingRecoveryUrl && !attemptedResume.has(editor)) {
        attemptedResume.add(editor)
        recovering.add(id)
        try {
          const recovery = await resumeEditor(editor, { signal })
          if (signal.aborted) return
          rememberRecovery(editor, recovery)
          workspace = recovery.workspace
        } catch (error) {
          // A lost reply can be recovered on the next reachable check, not in a request loop.
          if (!signal.aborted && mayBeTransient(error)) attemptedResume.delete(editor)
          throw error
        } finally { if (!signal.aborted) recovering.delete(id) }
      } else if (leaseExpired) {
        if (!editor.loaded) editor.launchFailed = true
        if (!rechecks.has(editor)) editor.error = true
        return
      }
      if (signal.aborted) return
      if (workspace?.id === id) editor.session.workspace = workspace
      if (editor.pendingRecoveryUrl && editor.session.workspace.mode === 'read') replaceFrame(editor)
      if (editor.resumeUncertain) editor.error = true
      else if (editor.loaded && !editor.pendingRecoveryUrl) editor.error = false
    } catch { if (!signal.aborted && !rechecks.has(editor)) editor.error = true }
    finally {
      if (checks.get(editor) === controller) checks.delete(editor)
      if (rechecks.delete(editor) && !signal.aborted) void checkEditor(editor)
    }
  }

  async function heartbeat(recheck = false): Promise<void> {
    await Promise.all(editors.value.map(editor => checkEditor(editor, recheck)))
  }
  return { editors, activeId, anchor, active, open, hide, reset, recover, heartbeat }
})
