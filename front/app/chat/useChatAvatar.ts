import { computed, ref, shallowRef, watch, type ComputedRef, type Ref } from 'vue'
import { sessionGeneration } from '@/core/api'
import { onReadSessionChanged, onSessionReadInvalidation } from '@/core/util/facade'
import { canRecheckAgentPortrait } from '@/core/util/composition/people/agentAvatarAccess'
import { chatService } from './services/chatService'

interface AvatarEntry {
  users: number
  url: Ref<string>
  request: AbortController | null
}

// Bound by mounted consumers, never retained across a visit to another page.
const avatars = new Map<number, AvatarEntry>()
let unsubscribe: (() => void) | undefined
let unsubscribeSession: (() => void) | undefined
let session: string | null = sessionGeneration()

function clear(entry: AvatarEntry): void {
  entry.request?.abort()
  entry.request = null
  if (entry.url.value) URL.revokeObjectURL(entry.url.value)
  entry.url.value = ''
}

async function load(id: number, entry: AvatarEntry): Promise<void> {
  clear(entry)
  const request = new AbortController()
  entry.request = request
  try {
    const blob = await chatService.agentAvatarBlob(id, request.signal)
    if (blob && !request.signal.aborted && avatars.get(id) === entry) entry.url.value = URL.createObjectURL(blob)
  } catch {
    // Initials remain available when the image request fails.
  } finally {
    if (entry.request === request) entry.request = null
  }
}

function onSessionChanged(authenticated: boolean): void {
  const next = authenticated ? sessionGeneration() : null
  if (next === session) return
  session = next
  for (const [id, entry] of avatars) {
    if (session === null) clear(entry)
    else void load(id, entry)
  }
}

function acquire(id: number): AvatarEntry {
  let entry = avatars.get(id)
  if (!entry) {
    if (!avatars.size) {
      session = sessionGeneration()
      unsubscribeSession = onReadSessionChanged(onSessionChanged)
      unsubscribe = onSessionReadInvalidation('agent-avatar', (key, refreshed) => {
        if (key === undefined) {
          const recheck = canRecheckAgentPortrait(refreshed, true)
          for (const [id, current] of avatars) {
            if (recheck && (current.url.value || current.request)) void load(id, current)
            else clear(current)
          }
        } else {
          const current = avatars.get(Number(key))
          if (current) void load(Number(key), current)
        }
      })
    }
    entry = { users: 0, url: ref(''), request: null }
    avatars.set(id, entry)
    void load(id, entry)
  } else if (!entry.request && !entry.url.value && session !== null) {
    // Bubbles share the mounted image until invalidation or last release.
    // A previous failure or missing portrait can still be retried.
    void load(id, entry)
  }
  entry.users++
  return entry
}

function release(id: number, entry: AvatarEntry): void {
  if (--entry.users) return
  clear(entry)
  avatars.delete(id)
  if (!avatars.size) {
    unsubscribeSession?.()
    unsubscribeSession = undefined
    unsubscribe?.()
    unsubscribe = undefined
  }
}

export function useChatAvatar(agentId: () => number): ComputedRef<string> {
  const current = shallowRef<AvatarEntry>()
  watch(agentId, (id, _previous, onCleanup) => {
    const entry = acquire(id)
    current.value = entry
    onCleanup(() => release(id, entry))
  }, { immediate: true })
  return computed(() => current.value?.url.value ?? '')
}
