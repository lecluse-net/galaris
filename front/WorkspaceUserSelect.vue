<template>
  <UserSelect v-model="user" :options="matches" :label="label" use-input :input-debounce="0"
    @filter="filter" @popup-hide="query = ''" />
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { UserSelect } from '@/core/user'

const { options, label } = defineProps<{
  options: readonly { value: number; label: string }[]
  label: string
}>()
const user = defineModel<number | null>({ required: true })
const query = ref('')
const normalize = (value: string) => value.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase()
const matches = computed(() => query.value
  ? options.filter(option => normalize(option.label).includes(query.value))
  : options)

function filter(value: string, update: (apply: () => void) => void) {
  update(() => { query.value = normalize(value.trim()) })
}
</script>
