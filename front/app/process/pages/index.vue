<template>
  <q-page class="q-pa-md">
    <PageHeader help-key="processes" :help-text="$t('contextHelpPages.processes')" :icon="navigationIcon('account_tree')" :title="t('nav.processes')" :description="t('nav.processes_desc')" />

    <div class="process-toolbar q-mb-md">
      <q-input v-model="filter" class="process-filter" dense outlined clearable debounce="250" maxlength="200" :placeholder="t('processes.filter')">
        <template #prepend><q-icon name="search" /></template>
      </q-input>
      <q-select v-model="archive" :options="archiveOptions" emit-value map-options dense outlined
        :label="t('processes.catalogue.archive')" />
      <q-btn color="primary" outline icon="refresh" :label="t('processes.refresh')" @click="refreshCatalogue" />
      <q-btn v-if="isDev && canEdit" color="primary" icon="add" :label="t('nativeProcesses.newProcess')" to="/process/new-internal" />
    </div>

    <ProcessCatalogue ref="catalogue" :runs-revision="runListRevision" />
  </q-page>
</template>

<script setup lang="ts">
import { computed, ref, useTemplateRef } from 'vue'
import { storeToRefs } from 'pinia'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { navigationIcon } from '@/core/navigation'
import { PageHeader } from '@/core/util'
import ProcessCatalogue from '../components/ProcessCatalogue.vue'
import { useProcessCatalogueStore } from '../stores/catalogueStore'

const isDev = import.meta.env.VITE_APP_ENV === 'dev'
const { t } = useI18n()
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.PROCESS_ADMIN) || privilegeStore.hasPrivilege(privileges.PROCESS_EDIT))
const catalogue = useTemplateRef('catalogue')
const runListRevision = ref(0)
const { filter, archive } = storeToRefs(useProcessCatalogueStore())
const archiveOptions = computed(() => [
  { label: t('processes.catalogue.active'), value: 'active' },
  { label: t('processes.catalogue.archived'), value: 'archived' },
  { label: t('processes.catalogue.allArchives'), value: 'all' },
])

async function refreshCatalogue(): Promise<void> {
  runListRevision.value++
  await catalogue.value?.reload()
}
</script>

<style scoped>
.process-toolbar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.process-filter { flex: 1 1 220px; min-width: 0; }
@media (max-width: 599px) {
  .process-toolbar { align-items: stretch; }
  .process-filter { flex-basis: 100%; }
}
</style>
