import { onBeforeUnmount, onMounted, ref } from 'vue'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { webmail, type Preferences } from '../../services/webmail'
import { defaults, preferences } from './reading'

export function useMailSettings(id: number) {
  const { t } = useI18n()
  const $q = useQuasar()
  const settings = ref(defaults())
  const showSettings = ref(false)
  const error = ref('')
  const busy = ref(false)
  const ready = ref(false)
  const lifetime = new AbortController()
  let revision = 0
  async function load() {
    busy.value = true
    try {
      const result = await webmail.preferences(id, lifetime.signal)
      if (lifetime.signal.aborted || !Number.isInteger(result.revision)) return
      revision = result.revision
      settings.value = preferences(result.settings)
      error.value = ''
      ready.value = true
    } catch { error.value = t('webmail.failed') }
    finally { busy.value = false }
  }
  async function save(value: Preferences) {
    if (busy.value || !ready.value) return
    busy.value = true
    try {
      const clean = preferences(value)
      revision = await webmail.setPreferences(id, revision, clean)
      if (lifetime.signal.aborted) return
      settings.value = clean
      error.value = ''
      showSettings.value = false
      return true
    } catch {
      error.value = t('webmail.settingsFailed')
      if (!showSettings.value && !lifetime.signal.aborted) $q.notify({ type: 'negative', message: error.value })
    } finally { busy.value = false }
  }
  async function edit() {
    if (!ready.value || error.value) await load()
    if (!lifetime.signal.aborted) showSettings.value = true
  }
  onMounted(load)
  onBeforeUnmount(() => lifetime.abort())
  return { settings, showSettings, settingsBusy: busy, settingsReady: ready, settingsError: error, saveSettings: save, editSettings: edit }
}
