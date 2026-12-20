<template>
  <AgentAvatar v-if="account.agent_id" :agent-id="account.agent_id" :name="account.owner"
    :has-avatar="account.has_avatar" :size="size" />
  <PersonAvatar v-else :name="account.owner" :user-id="account.user_id"
    :avatar-url="account.avatar_url" :size="size" />
</template>

<script setup lang="ts">
import { AgentAvatar } from '@/app/agent'
import { PersonAvatar } from '@/core/util'
import type { MailAccount } from '../../services/webmail'

defineProps<{ account: MailAccount; size: string }>()
</script>
