<template>
  <q-card tag="article" flat bordered class="project-card cursor-pointer" :aria-label="project.label"
    @click="!selecting && emit('open')">
    <div class="summary" role="button" :tabindex="selecting ? -1 : 0" :aria-disabled="selecting"
      :aria-label="t('project.openTasks', { name: project.label })"
      @keydown.enter.prevent="!selecting && emit('open')" @keydown.space.prevent @keyup.space="!selecting && emit('open')">
      <div class="identity flex flex-center">
        <LibraryIcon :icon="project.icon" :size="$q.screen.lt.sm ? '56px' : '76px'" />
      </div>
      <q-card-section class="column">
        <h2 class="text-h6 text-weight-bold q-ma-none">{{ project.label }}</h2>
        <p class="description text-body2 q-mt-sm q-mb-md">{{ project.description || t('project.detail.noDescription') }}</p>
        <div class="sharing">
          <div class="text-caption text-weight-medium q-mb-xs">{{ t('resourceSharing.title') }}</div>
          <span v-if="!project.sharing" class="text-caption">{{ t('project.sharingUnavailable') }}</span>
          <div v-else-if="recipients.length" class="recipients row">
            <q-chip v-for="grant in recipients" :key="grant.key" dense class="q-ma-none"
              :icon="grant.icon" :icon-right="grant.can_write ? 'edit' : 'visibility'"
              :aria-label="t('resourceSharing.grantRight', { name: grant.label, right: right(grant.can_write) })">
              <span class="ellipsis">{{ grant.label }}</span>
              <q-tooltip>{{ t('resourceSharing.grantRight', { name: grant.label, right: right(grant.can_write) }) }}</q-tooltip>
            </q-chip>
          </div>
          <span v-else class="row items-center text-body2">
            <q-icon name="lock" size="16px" class="q-mr-xs" />
            {{ t('resourceSharing.private') }}
          </span>
        </div>
      </q-card-section>
    </div>
    <q-separator />
    <q-card-actions class="q-px-md q-py-sm">
      <span class="text-caption">{{ t('project.cards.tasks') }} · {{ project.count }}</span>
      <q-space />
      <CopyResourceReference :uri="'galaris://project/' + project.id" @click.stop />
      <q-btn color="primary" :icon="project.can_manage ? 'edit' : 'visibility'"
        :label="t(project.can_manage ? 'common.edit' : 'common.open')" @click.stop="emit('edit')" />
    </q-card-actions>
  </q-card>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { CopyResourceReference, LibraryIcon } from '@/core/util'
import type { ProjectRow } from '../service'

const { project, selecting } = defineProps<{ project: ProjectRow; selecting: boolean }>()
const emit = defineEmits<{ open: []; edit: [] }>()
const { t } = useI18n()
const right = (write: boolean) => t(write ? 'resourceSharing.write' : 'resourceSharing.read')
const recipients = computed(() => {
  const sharing = project.sharing
  if (!sharing) return []
  const grants = sharing.grants.map(grant => ({
    key: `${grant.kind}:${grant.id}`, label: grant.label, can_write: grant.can_write,
    icon: { team: 'groups', user: 'person', agent: 'smart_toy' }[grant.kind],
  }))
  if (sharing.level === 'public') {
    grants.unshift({ key: 'public', label: t('resourceSharing.public'), icon: 'public', can_write: sharing.can_write })
  }
  return grants
})
</script>

<style scoped>
.project-card { display: flex; flex-direction: column; min-width: 0; }
.summary { display: grid; grid-template-columns: 120px minmax(0, 1fr); flex: 1; overflow-wrap: anywhere; }
.identity { background: var(--solaire-gray-light); }
.body--dark .identity { background: var(--solaire-gray-dark); }
h2 { line-height: 1.35; }
.description { display: -webkit-box; -webkit-line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; white-space: pre-line; }
.sharing { margin-top: auto; }
.recipients { gap: 6px; }
.recipients .q-chip { max-width: 100%; }
@media (max-width: 599px) {
  .summary { grid-template-columns: 80px minmax(0, 1fr); }
}
</style>
