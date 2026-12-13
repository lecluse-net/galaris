<template>
  <ProjectList />
  <TaskDialog v-if="taskId" :task-id="taskId" @update:task-id="switchTask" @close="close" />
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import ProjectList from './index.vue'
import { TaskDialog } from '../useTaskDialog'

const route = useRoute(), router = useRouter()
const taskId = computed(() => Number(route.params.id))
function switchTask(id: number) {
  void router.replace({ path: `/project/${id}`, query: route.query })
}
function close() {
  if (route.params.id) void router.replace({ path: '/project', query: route.query })
}
</script>
