<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M5 3L12 10L19 3L21 5L14 12L21 19L19 21L12 14L5 21L3 19L10 12L3 5Z"
      :fill="throwing ? 'currentColor' : 'none'" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ throwing?: boolean }>()
</script>
