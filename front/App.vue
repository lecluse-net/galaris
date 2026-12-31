<template>
  <MainLayout />
</template>

<script setup>
import { onMounted } from 'vue'
import { useMeta } from 'quasar'
import { useBrowserTheme } from '@/core/util/composition/quasar-user-options'
import { provideContextHelp, provideSignedInAvatar } from '@/core/user/facade'
import { MainLayout } from '@/app/index'
import { useAuthStore } from '@/core/user/facade'
import { configurePrivilegeCatalogue, useAuthorizeStore, usePrivilegeStore } from '@/core/authorize'
import { settings } from '@/core/settings'

useBrowserTheme()
useMeta({ title: settings.APP_LABEL })
configurePrivilegeCatalogue(settings.is_dev)
const authStore = useAuthStore()
provideSignedInAvatar()
provideContextHelp()
const authorizeStore = useAuthorizeStore()
const privilegeStore = usePrivilegeStore()

onMounted(async () => {
  // Initialize auth first (this loads token and user)
  await authStore.initializeAuth()
  // Initialize authorization store (watches token for role changes)
  authorizeStore.init()
  // Initialize privilege store (watches auth and role changes)
  privilegeStore.init()
})
</script>
