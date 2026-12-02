import { computed, onScopeDispose, shallowRef, watch } from 'vue'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'

/** A field owns only its edit. Unedited fields always read the confirmed value. */
export function useSettingDraft<T>(
    confirmed: () => T,
    scope: () => string,
    writable: () => boolean,
    revision: () => unknown = confirmed,
) {
    const edit = shallowRef<{ base: unknown; value: T } | null>(null)
    const value = computed({
        get: () => edit.value ? edit.value.value : confirmed(),
        set(next: T) {
            if (!writable()) return
            edit.value = Object.is(next, confirmed()) ? null : { base: edit.value ? edit.value.base : revision(), value: next }
        },
    })
    const dirty = computed(() => edit.value !== null && !Object.is(edit.value.value, confirmed()))
    const conflicted = computed(() => dirty.value && !Object.is(edit.value?.base, revision()))

    function discard(): void { edit.value = null }

    let active = true
    let context = 0
    function beginSave(preserveOnError = false) {
        const draft = edit.value
        const session = sessionGeneration()
        const started = context
        return (saved: boolean): boolean => {
            if (!active || session !== sessionGeneration() || started !== context || !writable()) return false
            if (edit.value === draft && (saved || !preserveOnError)) discard()
            else if (saved && edit.value && draft && Object.is(edit.value.base, draft.base)) {
                edit.value = { ...edit.value, base: revision() }
            }
            return true
        }
    }

    function reset(): void { context++; discard() }
    watch([scope, writable], reset, { flush: 'sync' })
    // A refresh can find the draft already saved elsewhere. A later update
    // must not resurrect that old edit as a conflict.
    watch(confirmed, latest => { if (edit.value && Object.is(edit.value.value, latest)) discard() })
    let activeSession = sessionGeneration()
    function sessionChanged(event: Event): void {
        const session = sessionGeneration()
        if (session !== activeSession || (event instanceof CustomEvent && event.detail === null)) {
            activeSession = session
            reset()
        }
    }
    window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
    window.addEventListener('storage', sessionChanged)
    onScopeDispose(() => {
        active = false
        window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
        window.removeEventListener('storage', sessionChanged)
    })
    return { value, dirty, conflicted, discard, beginSave }
}
