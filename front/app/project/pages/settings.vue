<template>
  <q-page class="q-pa-md">
    <PageHeader :icon="navigationIcon('assignment')" :title="t('configuration.pageTitle', { name: t('nav.project') })"
      :description="t('project.detail.settingsDescription')" />
    <q-linear-progress v-if="access.loading || loading" indeterminate :aria-label="t('common.loading')" />
    <q-banner v-else-if="!canConfigure" role="alert">{{ t('project.detail.failed') }}</q-banner>
    <q-banner v-else-if="failed" role="alert">
      {{ t('project.error') }}
      <template #action><q-btn color="primary" :label="t('common.retry')" @click="refresh" /></template>
    </q-banner>
    <ProjectCatalogEditor v-if="canConfigure && catalog" :catalog="catalog" :loading="loading || failed" @saved="refresh" />
    <div class="q-mt-md">
      <q-btn outline color="primary" icon="arrow_back" :label="t('common.back')" to="/params" />
    </div>
  </q-page>
</template>

<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { navigationIcon } from '@/core/navigation'
import { PageHeader } from '@/core/util'
import ProjectCatalogEditor from '../components/ProjectCatalogEditor.vue'
import { projectService, type ProjectCatalog } from '../service'
import { useProjectReader } from '../useProjectReader'

const { t } = useI18n()
const access = usePrivilegeStore()
const { allowed, revision, refresh } = useProjectReader()
const canConfigure = computed(() => allowed.value && access.hasPrivilege(privileges.PROJECT_CONFIG_EDIT))
const catalog = shallowRef<ProjectCatalog>()
const loading = ref(false), failed = ref(false)

watch([canConfigure, revision], async ([enabled], _, onCleanup) => {
  failed.value = false
  loading.value = enabled
  if (!enabled) {
    catalog.value = undefined
    return
  }
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  const { signal } = controller
  try {
    const result = await projectService.catalog(signal)
    if (!signal.aborted) catalog.value = result
  } catch {
    if (!signal.aborted) failed.value = true
  } finally {
    if (!signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>
