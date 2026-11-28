<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M12 3.5L21 20H3Z" :fill="throwing ? 'currentColor' : 'none'" stroke="currentColor" stroke-width="1.5" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ throwing: boolean }>()
</script>
