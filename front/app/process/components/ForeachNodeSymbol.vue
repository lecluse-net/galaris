<template>
  <svg :viewBox="`0 0 ${width} ${height}`" :width="width" :height="height"
    class="foreach-symbol" aria-hidden="true" focusable="false">
    <path d="M21.42 51.66L33.276 55.596 41.388 46.308A20.64 20.64 0 0 0 61.716 63.36H112.92L123.216 73.68 112.92 84H61.716
      A41.28 41.28 0 0 1 21.42 51.66Z" />
    <path d="M60.636 1.452A41.28 41.28 0 0 0 20.748 47.748L32.124 51.684 41.124 41.28
      A20.64 20.64 0 0 1 61.176 22.092L53.724 11.952Z" />
    <path d="M64.812 1.56A41.28 41.28 0 0 1 102.9 45.6L93.12 37.2 82.356 43.08
      A20.64 20.64 0 0 0 65.652 22.464L57.828 11.952Z" />
    <path d="M1.2 63.36H61.716A20.64 20.64 0 0 0 81.9 47.016L92.736 41.364 102.372 49.884
      A41.28 41.28 0 0 1 61.716 84H1.2L8.544 73.68Z" />
  </svg>
</template>

<script lang="ts">
export const foreachSymbol = {
  width: 124.416,
  height: 86.88,
  inputPortX: 8.544,
  donePortX: 123.216,
  sidePortY: 73.68,
  eachPortX: 71.76,
  eachPortY: 2.676,
} as const
</script>

<script setup lang="ts">
const { width, height } = foreachSymbol
</script>

<style scoped>
.foreach-symbol {
  overflow: hidden;
  pointer-events: none;
  fill: var(--node-fill);
  stroke: var(--node-accent);
  stroke-width: var(--node-border-width);
  stroke-linejoin: round;
}
</style>
