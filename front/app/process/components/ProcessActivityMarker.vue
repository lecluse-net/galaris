<template>
  <svg viewBox="0 0 30 12" class="activity-marker" aria-hidden="true" focusable="false">
    <g v-if="embedded" :transform="loop ? undefined : 'translate(9 0)'">
      <rect x="0.75" y="0.75" width="10.5" height="10.5" />
      <path d="M3 6H9M6 3V9" />
    </g>
    <path v-if="loop === 'standard'" :transform="embedded ? undefined : 'translate(-7.5 0)'"
      d="M18 7a4.5 4.5 0 1 1 2.75 3M18 3.8V7h3.2" />
    <path v-else-if="loop" :transform="embedded ? undefined : 'translate(-7.5 0)'"
      :d="loop === 'parallel' ? 'M18 1V11M22 1V11M26 1V11' : 'M16 2H29M16 6H29M16 10H29'" />
  </svg>
</template>

<script setup lang="ts">
const { embedded, loop } = defineProps<{ embedded: boolean; loop?: 'standard' | 'parallel' | 'sequential' }>()
</script>

<style scoped>
.activity-marker { fill: none; stroke: var(--diagram-text); stroke-width: 1.5; pointer-events: none; }
</style>
