<template>
    <div v-if="canEdit">
        <q-banner v-if="error" rounded role="alert" class="q-mb-sm">{{ t('messagingProviders.matrix.toolError') }}</q-banner>
        <div v-if="checking" role="status" class="text-body2 q-mb-sm">{{ t('messagingProviders.matrix.checkingServices') }}</div>
        <div v-else-if="conflict" role="status" class="text-body2 q-mb-sm">{{ t('messagingProviders.matrix.toolConflict') }}</div>
        <div v-else-if="checked && !matrixTool && !homeserver" role="status" class="text-body2 q-mb-sm">{{ t('messagingProviders.matrix.homeserverRequired') }}</div>
        <q-btn v-if="checked && !matrixTool && !conflict" color="primary" icon="add" no-caps
            :label="t('messagingProviders.matrix.createService')" :loading="creating" :disable="!homeserver" @click="createService" />
        <q-btn v-else-if="error && !checking" color="primary" icon="refresh" no-caps
            :label="t('common.retry')" @click="loadTools()" />
        <q-btn v-else-if="!checking && (matrixTool || conflict)" to="/services" outline color="primary" icon="settings" no-caps
            :label="t('messagingProviders.matrix.openServices')" />
    </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useServiceStore } from '../stores/serviceStore'

const props = defineProps<{ settings?: Record<string, string | null> }>()
const { t } = useI18n()
const privilegeStore = usePrivilegeStore()
const serviceStore = useServiceStore()
const homeserver = computed(() => props.settings?.MESSENGER_MATRIX_HOMESERVER?.trim() ?? '')
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.SERVICE_EDIT))
const creating = ref(false)
const error = ref(false)
const checked = ref(false)
const checking = ref(false)
const matrixTool = computed(() => serviceStore.services.find(tool => tool.messenger_config?.service === 'matrix'))
const conflict = computed(() => !matrixTool.value && serviceStore.services.some(tool => tool.code === 'matrix'))

async function loadTools(force = false): Promise<boolean> {
    if (!canEdit.value || checking.value) return false
    checking.value = true
    checked.value = false
    error.value = false
    try {
        await serviceStore.fetchServices(force)
        checked.value = true
        return true
    } catch {
        error.value = true
        return false
    } finally {
        checking.value = false
    }
}

watch(canEdit, allowed => {
    if (allowed) void loadTools()
    else checked.value = false
}, { immediate: true })

async function createService(): Promise<void> {
    if (!canEdit.value || creating.value || checking.value || !checked.value || !homeserver.value || matrixTool.value || conflict.value) return
    creating.value = true
    error.value = false
    try {
        // Refresh before writing: another Service may have been configured since opening.
        if (!await loadTools(true) || !canEdit.value || !homeserver.value || matrixTool.value || conflict.value) return
        await serviceStore.createService({
            code: 'matrix',
            label: 'Matrix',
            messenger_config: {
                service: 'matrix',
                settings: { homeserver: homeserver.value },
                param_map: { user_id: 'user_id', token: 'token', password: 'password' },
            },
            connection_schema: { params: {
                user_id: { type: 'string', required: true, default: '',
                    label: t('messagingProviders.matrix.userIdLabel'), description: t('messagingProviders.matrix.userIdDescription') },
                token: { type: 'password', required: false, default: '',
                    label: t('messagingProviders.matrix.tokenLabel'), description: t('messagingProviders.matrix.tokenDescription') },
                password: { type: 'password', required: false, default: '',
                    label: t('messagingProviders.matrix.passwordLabel'), description: t('messagingProviders.matrix.passwordDescription') },
            } },
        })
    } catch {
        error.value = true
    } finally {
        creating.value = false
    }
}
</script>
