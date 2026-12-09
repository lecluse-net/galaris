<template>
  <section class="code-workspace-pane" :aria-label="t('code.title')">
    <q-toolbar v-if="showToolbar !== false">
      <q-icon name="code" class="q-mr-sm" />
      <q-toolbar-title class="text-body2 ellipsis">{{ editor?.session.workspace.label ?? t('code.title') }}</q-toolbar-title>
      <slot name="actions" />
      <q-btn flat round dense icon="close" :aria-label="t('code.hide')" @click="emit('hide')" />
    </q-toolbar>
    <div v-if="editor?.pendingRecoveryUrl" class="row justify-end q-pa-sm">
      <q-btn color="primary" :label="t('code.reloadTitle')" @click="requestReload" />
    </div>
    <q-banner v-else-if="editor?.launchFailed && !editor.loaded" role="alert">
      {{ t('code.launchFailed') }}
      <template #action><q-btn color="primary" :label="t('code.reopenTitle')" @click="recover(false)" /></template>
    </q-banner>
    <div ref="anchor" class="code-workspace-anchor"><q-inner-loading :showing="!editor?.loaded && !editor?.launchFailed" /></div>
    <q-dialog data-confirmation v-model="confirmReload" :aria-label="t('code.reloadTitle')">
      <q-card style="max-width: 560px">
        <DialogHeader :title="t('code.reloadTitle')" :close-label="t('common.close')" />
        <q-card-section class="galaris-dialog-body">{{ t('code.reloadWarning') }}</q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn color="primary" :label="t('common.cancel')" v-close-popup />
          <q-btn data-autofocus color="primary" :label="t('code.reloadConfirm')" @click="recover(true)" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </section>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import { useCodeStore } from '../stores/codeStore'
import { codeErrorTranslationKey } from '../services/codeService'
const { workspaceId, showToolbar = true } = defineProps<{ workspaceId: string; showToolbar?: boolean }>()
const emit = defineEmits<{ hide: [] }>()
const store = useCodeStore()
const { t } = useI18n()
const $q = useQuasar()
const anchor = ref<HTMLElement | null>(null)
const confirmReload = ref(false)
const editor = computed(() => store.editors.find(item => item.session.workspace.id === workspaceId))
const reloadContext = computed(() => ({
  id: workspaceId, sessionId: editor.value?.session.id, frameVersion: editor.value?.frameVersion,
}))
let confirmationContext: typeof reloadContext.value | undefined
watch(reloadContext, () => { confirmReload.value = false; confirmationContext = undefined }, { flush: 'sync' })
watch([anchor, () => workspaceId], ([element, id]) => { store.anchor = element; store.activeId = id }, { immediate: true, flush: 'post' })
onBeforeUnmount(() => { if (store.anchor === anchor.value) store.hide() })
function requestReload(): void {
  confirmationContext = reloadContext.value
  confirmReload.value = true
}
async function recover(confirmed: boolean): Promise<void> {
  const context = reloadContext.value
  if (confirmed && confirmationContext !== context) return
  if (confirmed) confirmReload.value = false
  try { await store.recover(context.id, confirmed) }
  catch (error) {
    if (reloadContext.value !== context) return
    $q.notify({ type: 'negative', message: t(codeErrorTranslationKey(error)) })
  }
}
</script>

<style scoped>
.code-workspace-pane { display: flex; flex-direction: column; min-width: 0; min-height: 0; height: 100%; overflow: hidden; }
.code-workspace-anchor { flex: 1; position: relative; min-height: 0; }
</style>
