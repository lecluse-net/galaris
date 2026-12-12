<template>
  <ProjectList />
  <TaskDialog v-if="taskId" :key="taskId" :task-id="taskId" @close="close" />
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import ProjectList from './index.vue'
import { TaskDialog } from '../useTaskDialog'

const route = useRoute(), router = useRouter()
const taskId = computed(() => Number(route.params.id))
function close() {
  if (route.params.id) void router.replace({ path: '/project', query: route.query })
}
</script>
