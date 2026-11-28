<template>
  <div v-for="group in groups" :key="group.key" role="group" :aria-label="t(`nativeProcesses.activityGroups.${group.key}`)">
    <q-item-label header>{{ t(`nativeProcesses.activityGroups.${group.key}`) }}</q-item-label>
    <q-item v-for="kind in group.kinds" :key="kind" clickable v-close-popup @click="emit('select', kind)">
      <q-item-section avatar><q-icon :name="activityIcon(kind)" /></q-item-section>
      <q-item-section>{{ t(activityLabelKey(kind)) }}</q-item-section>
    </q-item>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { activityGroups, activityNodeKind, activityLabelKey, nodeIcons, type ActivityKind } from '../graphEditing'

const props = withDefaults(defineProps<{ typed: boolean; allowStart?: boolean; allowEnd?: boolean }>(), { allowEnd: true })
const emit = defineEmits<{ select: [kind: ActivityKind] }>()
const { t } = useI18n()

function activityIcon(kind: ActivityKind): string {
  if (kind === 'synchronization') return 'call_merge'
  return nodeIcons[activityNodeKind(kind)]
}

const typedOnly: ActivityKind[] = ['call', 'foreach', 'timer', 'event_wait']
const groups = computed(() => activityGroups.map(group => ({
  ...group,
  kinds: group.kinds.filter(kind =>
    (kind !== 'start' || props.allowStart)
    && (activityNodeKind(kind) !== 'end' || props.allowEnd)
    && (props.typed || !typedOnly.includes(kind))),
})).filter(group => group.kinds.length > 0))
</script>
