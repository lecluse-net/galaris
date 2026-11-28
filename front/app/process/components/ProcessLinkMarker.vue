<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M3 8.5H12V4L21 12L12 20V15.5H3Z" :fill="throwing ? 'currentColor' : 'none'" stroke="currentColor" stroke-width="1.5" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ throwing: boolean }>()
</script>
