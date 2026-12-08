<template>
  <q-page />
</template>

<script setup lang="ts">
import { onBeforeMount } from 'vue'
import { useRoute, useRouter } from 'vue-router'

const route = useRoute()
const router = useRouter()

onBeforeMount(() => {
  void router.replace({
    path: '/work',
    query: { ...route.query, tab: 'llm' },
  })
})
</script>
