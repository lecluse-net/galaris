<template>
  <q-dialog :model-value="true" @update:model-value="emit('close')">
    <q-card class="galaris-dialog-card" style="width: 580px; max-width: 100%">
      <DialogHeader :title="t('webmail.settings')" icon="tune" />
      <q-card-section class="galaris-dialog-body scroll q-gutter-y-sm">
        <div class="text-weight-medium">{{ account }}</div>
        <div class="column">
          <q-toggle v-for="name in switches" :key="name" v-model="form[name]" :label="t('webmail.' + name)" />
        </div>
        <div v-if="form.shortcuts" class="text-caption">{{ t('webmail.keyHelp') }}</div>
        <div v-if="form.external" class="text-caption">{{ t('webmail.privacy') }}</div>
        <q-select v-model="form.readDelay" dense outlined :label="t('webmail.autoRead')" :options="delays" emit-value map-options />
        <template v-if="compose">
          <q-select v-model="form.undoSeconds" dense outlined :label="t('webmail.undoDelay')" :options="delays" emit-value map-options />
          <q-input v-model="form.signature" outlined dense type="textarea" autogrow maxlength="4000" :label="t('webmail.signature')" />
          <div class="row items-center">
            <strong class="col">{{ t('webmail.templates') }}</strong>
            <q-btn dense flat round color="primary" icon="add" :aria-label="t('webmail.newTemplate')" :disable="form.templates.length >= 20"
              @click="form.templates.push({ name: '', body: '' })" />
          </div>
          <div v-for="(item, i) in form.templates" :key="i" class="q-gutter-y-xs">
            <q-input v-model="item.name" dense outlined maxlength="80" :label="t('webmail.templateName')">
              <template #append><q-btn dense flat round color="negative" icon="delete" :aria-label="t('common.delete')" @click="form.templates.splice(i, 1)" /></template>
            </q-input>
            <q-input v-model="item.body" dense outlined autogrow type="textarea" maxlength="8000" :label="t('webmail.body')" />
          </div>
        </template>
        <q-banner v-if="error" role="alert" class="bg-solaire-red-light">{{ error }}</q-banner>
      </q-card-section>
      <q-card-actions align="right" class="galaris-dialog-actions">
        <q-btn v-close-popup color="secondary" :label="t('common.cancel')" />
        <q-btn color="primary" :label="t('common.save')" :loading="busy" :disable="form.templates.some(item => !item.name.trim() || !item.body.trim())"
          @click="emit('save', form)" />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>
<script setup lang="ts">
import { ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import type { Preferences } from '../../services/webmail'
const props = defineProps<{ value: Preferences; account: string; compose: boolean; busy: boolean; error: string }>()
const emit = defineEmits<{ save: [value: Preferences]; close: [] }>()
const form = ref<Preferences>(JSON.parse(JSON.stringify(props.value)))
const { t } = useI18n()
const switches = ['compact', 'threads', 'textOnly', 'external', 'shortcuts'] as const
const delays = [0, 2, 5, 10, 30].map(value => ({ value, label: value ? t('webmail.seconds', { n: value }) : t('webmail.off') }))
</script>
