<template>
  <svg :width="caseWhenWidth" :height="height" class="case-when-symbol" aria-hidden="true" focusable="false">
    <rect x="1" y="1" :width="caseWhenWidth - 2" :height="height - 2" rx="4" />
    <text :x="caseWhenWidth / 2" :y="caseWhenHeader / 2" class="case-heading" text-anchor="middle">
      {{ title.length > 15 ? title.slice(0, 14) + '…' : title }}
    </text>
    <g v-for="(output, index) in outputs" :key="output">
      <line x1="1" :x2="caseWhenWidth - 1" :y1="caseWhenHeader + index * caseWhenRow"
        :y2="caseWhenHeader + index * caseWhenRow" />
      <text :x="caseWhenWidth - 14" :y="caseWhenPortPoint(outputs, output).y" text-anchor="end">
        {{ t('nativeProcesses.caseWhen.when', { number: index + 1 }) }}
      </text>
    </g>
    <line x1="1" :x2="caseWhenWidth - 1" :y1="height - caseWhenFooter" :y2="height - caseWhenFooter" />
    <text :x="caseWhenWidth / 2" :y="height - caseWhenFooter / 2" class="case-heading" text-anchor="middle">
      {{ t('nativeProcesses.caseWhen.else') }}
    </text>
    <template v-if="showPorts">
      <circle v-for="point in points" :key="`${point.x}-${point.y}`" :cx="point.x" :cy="point.y" r="4" />
    </template>
  </svg>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { caseWhenFooter, caseWhenHeader, caseWhenHeight, caseWhenPortPoint, caseWhenRow, caseWhenWidth } from '../graphEditing'

const props = defineProps<{ title: string; outputs: string[]; showPorts?: boolean }>()
const { t } = useI18n()
const height = computed(() => caseWhenHeight(props.outputs))
const points = computed(() => [caseWhenPortPoint(props.outputs),
  ...[...props.outputs, 'else'].map(output => caseWhenPortPoint(props.outputs, output))])
</script>

<style scoped>
.case-when-symbol { display: block; overflow: visible; }
.case-when-symbol rect { fill: var(--status-fill, var(--node-fill)); stroke: var(--status-accent, var(--node-accent)); stroke-width: 2px; }
.case-when-symbol line { stroke: var(--status-accent, var(--node-accent)); stroke-opacity: .38; }
.case-when-symbol text { fill: var(--diagram-text); font-size: 13px; dominant-baseline: central; }
.case-when-symbol .case-heading { font-weight: 700; }
.case-when-symbol circle { fill: var(--diagram-surface); stroke: var(--node-accent); stroke-width: 1.5px; }
</style>
