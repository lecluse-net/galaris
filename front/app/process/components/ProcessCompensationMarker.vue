<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path d="M3 12L11.5 6V18Z M12.5 12L21 6V18Z" :fill="throwing ? 'currentColor' : 'none'"
      stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ throwing?: boolean }>()
</script>
