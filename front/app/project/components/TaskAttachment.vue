<template>
  <div class="row items-center q-col-gutter-sm">
    <q-input v-model="uri" class="col" outlined dense :label="t('project.detail.file')" maxlength="4096" @keydown.enter.prevent="add(uri)" />
    <div v-if="canBrowse">
      <q-btn flat round icon="folder_open" :aria-label="t('project.detail.browse')" :disable="busy" @click="open = true" />
    </div>
    <div>
      <q-btn color="primary" icon="attach_file" :label="t('project.detail.attach')" :disable="busy || !uri" @click="add(uri)" />
    </div>
    <q-dialog v-model="open" :aria-label="t('project.detail.browse')" @hide="selection = []">
      <q-card class="column no-wrap" style="width: 960px; max-width: 95vw; height: 80vh">
        <DialogHeader :title="t('project.detail.browse')" />
        <q-card-section class="galaris-dialog-body column no-wrap col">
          <AgentSelect v-model="agent" outlined dense :label="t('agent.selectPlaceholder')" @update:model-value="selection = []" />
          <AgentFileBrowser v-if="agent" :key="agent" v-model:selected="selection" class="col" :agent-id="agent" selection
            @confirm="choose" />
        </q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn v-close-popup color="primary" :label="t('common.cancel')" />
          <q-btn color="primary" :label="t('project.detail.attach')" :disable="selection.length !== 1 || busy" @click="choose" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </div>
</template>

<script setup lang="ts">
import { computed, defineAsyncComponent, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AgentSelect } from '@/app/agent'
import type { FileEntry } from '@/app/file_share/interface'
import { DialogHeader } from '@/core/util'
import { privileges, usePrivilegeStore } from '@/core/authorize'

const AgentFileBrowser = defineAsyncComponent(async () => (await import('@/app/file_share/interface')).AgentFileBrowser)
const { busy, attach } = defineProps<{ busy: boolean; attach: (uri: string) => Promise<boolean> }>()
const { t } = useI18n()
const access = usePrivilegeStore()
const canBrowse = computed(() => access.hasAnyPrivilege([privileges.FILE_ACCESS, privileges.FILE_EDIT]))
const uri = ref(''), open = ref(false)
const agent = ref<number | null>(null)
const selection = ref<FileEntry[]>([])

function choose() {
  if (selection.value.length !== 1 || busy) return
  uri.value = selection.value[0].uri
  open.value = false
  void add(uri.value)
}

async function add(value: string) {
  if (value && !busy && await attach(value) && value === uri.value) uri.value = ''
}
</script>
