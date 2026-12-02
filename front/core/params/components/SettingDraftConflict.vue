<template>
    <q-banner role="alert" rounded class="bg-solaire-orange-light text-solaire-orange q-my-sm">
        {{ t('configuration.draftConflict') }}
        <template #action>
            <q-btn color="primary" :label="t('configuration.useSavedValue')" :disable="saving" @click="emit('discard')" />
            <q-btn color="primary" :label="t('configuration.saveDraftVersion')" :disable="saving" @click="emit('save')" />
        </template>
    </q-banner>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'

defineProps<{ saving: boolean }>()
const emit = defineEmits<{ discard: []; save: [] }>()
const { t } = useI18n()
</script>
