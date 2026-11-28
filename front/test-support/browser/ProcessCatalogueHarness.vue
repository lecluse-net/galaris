<template>
  <ProcessPage v-if="route.path === '/process'" />
  <q-page v-else class="q-pa-md"><NativeProcessEditor :code="route.path.split('/').at(-1)" /></q-page>
</template>

<script setup lang="ts">
import { useRoute } from 'vue-router'
import ProcessPage from '@/app/process/pages/index.vue'
import NativeProcessEditor from '@/app/process/components/NativeProcessEditor.vue'
const route = useRoute()
</script>
