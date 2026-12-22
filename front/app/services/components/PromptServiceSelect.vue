<template>
    <q-select outlined dense use-input emit-value :input-debounce="0" :model-value="null"
        :label="t('promptEditor.service')" :options="options" :disable="disable"
        hide-bottom-space :error="failed" :error-message="t('services.listLoadError')"
        @filter="filter" @update:model-value="emit('select', $event)">
        <template #no-option>
            <q-item><q-item-section class="text-grey-7">{{ t('promptEditor.enterCode') }}</q-item-section></q-item>
        </template>
    </q-select>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useServiceStore } from '../stores/serviceStore'
import { toolMessageKey } from '../presentation'

defineProps<{ disable: boolean }>()
const emit = defineEmits<{ select: [code: string] }>()
const { t } = useI18n()
const access = usePrivilegeStore()
const services = useServiceStore()
const canList = computed(() => access.hasAnyPrivilege([privileges.SERVICE_ACCESS, privileges.SERVICE_EDIT]))
const canReadConnections = computed(() => access.hasAnyPrivilege([privileges.CONNECTION_ACCESS, privileges.CONNECTION_EDIT]))
const query = ref('')
const failed = ref(false)

const options = computed(() => {
    const available = canList.value ? services.services : canReadConnections.value ? services.connectionOptions : []
    const code = query.value.trim()
    const matches = available.map(service => {
        const key = !service.can_edit && toolMessageKey(service.code, 'label')
        return { label: `${key ? t(key) : service.label} · ${service.code}`, value: service.code }
    }).filter(option => option.label.toLowerCase().includes(code.toLowerCase()))
    if (!matches.length && code && !/[\s{}]/.test(code)) {
        matches.push({ label: t('promptEditor.useCode', { code }), value: code })
    }
    return matches
})

async function filter(text: string, update: (apply: () => void) => void) {
    let error = false
    try {
        if (canList.value) await services.fetchServices()
        else if (canReadConnections.value) await services.loadConnectionOptions()
    } catch {
        error = true
    }
    update(() => {
        failed.value = error
        query.value = text
    })
}
</script>
