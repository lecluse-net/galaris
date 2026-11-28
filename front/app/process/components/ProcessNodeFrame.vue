<template>
  <svg class="node-frame" aria-hidden="true" focusable="false">
    <g v-if="boundary || intermediate" :stroke-dasharray="dashed ? '4 3' : undefined" stroke-width="1.4">
      <circle :cx="intermediate ? 32 : 18" :cy="intermediate ? 32 : 18" :r="intermediate ? 31 : 17" />
      <circle :cx="intermediate ? 32 : 18" :cy="intermediate ? 32 : 18" :r="intermediate ? 28 : 14" />
    </g>
    <template v-else>
      <rect width="100%" height="100%" :rx="radius" :stroke-dasharray="dotted ? '1 3' : dashed ? '6 4' : undefined"
        :stroke-width="transaction || dotted ? '1.25' : undefined" />
      <rect v-if="transaction" x="4" y="4" class="transaction-inner" :rx="radius - 3" stroke-width="1.25" />
    </template>
  </svg>
</template>

<script setup lang="ts">
defineProps<{ radius: number; dotted?: boolean; dashed?: boolean; boundary?: boolean; intermediate?: boolean; transaction?: boolean }>()
</script>

<style scoped>
/* CSS borders snap fractional widths to device pixels before the board is scaled.
   An SVG stroke preserves the reference's 1.5 / 2 / 2.2 widths at every zoom. */
.node-frame { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; pointer-events: none; fill: none; stroke: var(--node-accent); stroke-width: var(--node-border-width); }
.transaction-inner { width: calc(100% - 8px); height: calc(100% - 8px); }
</style>
