<template>
  <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    <path :d="parallel ? 'M9 3H15V9H21V15H15V21H9V15H3V9H9Z' : 'M12 3L21 10L17.5 21H6.5L3 10Z'"
      :fill="throwing ? 'currentColor' : 'none'" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" />
  </svg>
</template>

<script setup lang="ts">
defineProps<{ parallel?: boolean; throwing?: boolean }>()
</script>
