<route lang="json">
{ "path": "/mail" }
</route>

<template>
  <q-page class="q-pa-md">
    <PageHeader :icon="navigationIcon('mail')" :title="t('mailJournal.title')" :description="t('mailJournal.description')" />
    <WebmailPanel />
  </q-page>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { navigationIcon } from '@/core/navigation'
import { PageHeader } from '@/core/util'
import WebmailPanel from '../components/webmail/WebmailPanel.vue'

const { t } = useI18n()
</script>
