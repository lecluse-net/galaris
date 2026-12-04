<template>
  <PersonAvatar :name="name" :user-id="userId" :avatar-url="avatarUrl" :size="size" />
</template>

<script setup lang="ts">
import { PersonAvatar } from '@/core/util/facade'

defineProps<{
  name: string
  userId?: number | null
  avatarUrl?: string | null
  size?: string
}>()
</script>
