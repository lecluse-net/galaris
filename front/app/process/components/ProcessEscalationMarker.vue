<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M12 3.5L20.5 20L12 15.5L3.5 20Z" :fill="throwing ? 'currentColor' : 'none'"
      stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ throwing: boolean }>()
</script>
