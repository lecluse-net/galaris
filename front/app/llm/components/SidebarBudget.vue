<template>
  <div v-if="displayed.length" class="sidebar-budget">
    <BudgetGauge v-for="envelope in displayed" :key="envelope.period" :envelope="envelope" compact />
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useLiveBudget } from '../stores/budgetStore'
import BudgetGauge from './BudgetGauge.vue'

const budget = useLiveBudget('sidebar')
const displayed = computed(() => budget.overview?.account.envelopes.filter(item => item.limit !== null) ?? [])
</script>

<style scoped>
.sidebar-budget {
  display: grid;
  grid-template-columns: max-content minmax(0, 1fr) max-content;
  column-gap: 4px;
  margin-block-start: 10px;
  padding: 2px 10px;
  container: sidebar-budget / inline-size;
}
</style>
