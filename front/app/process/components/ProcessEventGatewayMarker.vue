<template>
  <svg viewBox="0 0 32 32" class="event-gateway-marker" aria-hidden="true" focusable="false">
    <circle cx="16" cy="16" r="14.5" />
    <circle v-if="!instantiating" cx="16" cy="16" r="11.75" />
    <path v-if="parallel" d="M16 7V25M7 16H25" />
    <path v-else d="M16 7.5 23.9 13.2 20.9 22.5H11.1L8.1 13.2Z" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ instantiating?: boolean; parallel?: boolean }>()
</script>

<style scoped>
.event-gateway-marker { fill: none; stroke: var(--diagram-text); stroke-width: 1.25; pointer-events: none; }
</style>
