<template>
  <q-dialog data-confirmation v-model="showDelete">
    <q-card class="galaris-dialog-card">
      <q-card-section class="galaris-dialog-title row items-center">
        <q-icon name="warning" size="28px" />
        <span class="q-ml-sm text-h6">{{ $t('common.deleteConfirmTitle') }}</span>
        <q-space />
        <q-btn icon="close" flat round dense v-close-popup class="text-white" :aria-label="$t('common.close')" />
      </q-card-section>
      <q-card-section class="galaris-dialog-body">{{ deleteMessage }}</q-card-section>
      <q-card-actions class="galaris-dialog-actions" align="right">
        <q-btn outline  :label="$t('common.cancel')" color="primary" v-close-popup />
        <q-btn data-autofocus
          v-if="canEdit"

          :label="$t('common.delete')"
          color="negative"
          v-close-popup
          @click="$emit('confirm-delete')"
        />
      </q-card-actions>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
defineProps<{
  canEdit: boolean
  deleteMessage: string
}>()

defineEmits<{
  'confirm-delete': []
}>()

const showDelete = defineModel<boolean>('showDelete', { required: true })
</script>
