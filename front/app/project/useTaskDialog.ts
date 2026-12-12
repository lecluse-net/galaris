import { defineAsyncComponent, inject, provide, ref, type InjectionKey } from 'vue'

export const TaskDialog = defineAsyncComponent(() => import('./components/TaskDialog.vue'))

type OpenTask = (id: number, event?: Event) => void
const openKey: InjectionKey<OpenTask> = Symbol('openProjectTask')

// Keep the dialog with its owning view, even when a refresh replaces a row.
// A nested task has its own host so that closing it restores the first task.
export function useTaskDialog() {
  const selectedTask = ref<number>()
  const openTask: OpenTask = (id, event) => {
    if (event instanceof MouseEvent && (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || event.button)) return
    event?.preventDefault()
    selectedTask.value = id
  }
  provide(openKey, openTask)
  return { selectedTask, openTask }
}

export function useTaskLink() {
  return inject(openKey, () => {})
}
