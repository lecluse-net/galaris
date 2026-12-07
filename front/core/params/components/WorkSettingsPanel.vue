<template>
    <div class="work-settings-panel">
        <div class="text-h6 text-primary q-mb-sm">{{ t('workSettings.title') }}</div>
        <div class="text-body2 text-grey-7 q-mb-lg">{{ t('workSettings.subtitle') }}</div>

        <q-banner rounded class="work-settings-warning q-mb-lg">
            <template #avatar>
                <q-icon name="warning_amber" color="warning" size="md" />
            </template>
            <div class="text-subtitle2">{{ t('workSettings.warningTitle') }}</div>
            <div class="text-body2">{{ t('workSettings.warning') }}</div>
        </q-banner>

        <SettingsBlock v-for="group in groups" :key="group.key"
            :title="t(`workSettings.groups.${group.key}.title`)"
            :description="t(`workSettings.groups.${group.key}.subtitle`)"
            :icon="group.icon" :advanced="group.advanced">
            <SettingsFields :fields="group.fields" :columns="2" :expand-advanced="!group.advanced" />
        </SettingsBlock>
        <component v-for="contribution in workExecutionSettings" :key="contribution.kind"
            :is="contribution.workExecutionComponent" />
    </div>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import { workGroups as groups } from '../settingsLayout'
import { workExecutionSettings } from '../bridgeSettings'
import SettingsBlock from './SettingsBlock.vue'
import SettingsFields from './SettingsFields.vue'

const { t } = useI18n()
</script>

<style scoped>
.work-settings-warning {
    background: var(--solaire-orange-light);
    color: inherit;
}

body.body--dark .work-settings-warning {
    background: var(--solaire-orange-dark);
}

@media (max-width: 1023px) {
    .work-settings-warning {
        margin-bottom: 20px;
    }
}

@media (max-width: 599px) {
    .work-settings-warning :deep(.q-banner__avatar) {
        padding-right: 8px;
    }

    .work-settings-group :deep(.q-field__label) {
        max-width: calc(100% - 12px);
    }
}
</style>
