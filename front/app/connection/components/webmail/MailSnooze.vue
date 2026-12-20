<template>
  <q-dialog :model-value="true" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card" style="width: 420px; max-width: 100%">
      <DialogHeader :title="t('webmail.snooze')" icon="snooze" />
      <q-card-section class="galaris-dialog-body">
        <q-input v-model="when" autofocus type="datetime-local" stack-label outlined :label="t('webmail.until')" />
        <p class="q-mt-sm">{{ t('webmail.snoozeHelp') }}</p>
      </q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn v-close-popup color="secondary" :label="t('common.cancel')" />
        <q-btn color="primary" :label="t('webmail.snooze')" :loading="busy" :disable="!(Date.parse(when) > Date.now())"
          @click="emit('save', new Date(when).toISOString())" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>
<script setup lang="ts">
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
defineProps<{ busy: boolean }>()
const emit = defineEmits<{ close: []; save: [until: string] }>()
const { t } = useI18n()
const when = ref('')
</script>
