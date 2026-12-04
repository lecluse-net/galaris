<template>
  <UserSelect v-model="selected" :options="options" label="Account" />
  <OwnerAvatar :owner="{ kind: 'user', id: 1, label: 'Synthetic account', avatar_url: original }" size="32px" />
  <InternalParticipantAvatar :user-id="1" name="Synthetic account" :avatar-url="original" />
  <UserAvatar :user-id="2" name="Another account" :avatar-url="other" />
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { UserAvatar, UserSelect } from '@/core/user'
import OwnerAvatar from '@/app/share/components/OwnerAvatar.vue'
import InternalParticipantAvatar from '@/app/chat/components/InternalParticipantAvatar.vue'

const { original, other } = defineProps<{ original: string; other: string }>()
const selected = ref(1)
const options = [{ value: 1, label: 'Synthetic account', avatarUrl: original }]
</script>
