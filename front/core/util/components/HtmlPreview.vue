<template>
  <div v-if="mode !== 'static' && !graphic" ref="preview" class="resource-preview-grid q-mt-sm" @click.stop>
    <ResourcePreviewBlock
      :title="filename" :subtitle="t('htmlPreview.title')" :image="image" icon="html"
      :open-label="t('common.open') + ' ' + filename" :disabled="streaming" @open="openTab"
    >
      <template v-if="streaming || preparing || (thumbnail && !image && !failed)" #preview>
        <q-spinner color="primary" size="24px" />
      </template>
      <template v-if="!streaming" #actions>
        <q-btn v-if="failed" flat round dense size="sm" icon="refresh" class="resource-preview-action"
          :aria-label="t('common.retry')" @click="attempt++">
          <q-tooltip>{{ t('common.retry') }}</q-tooltip>
        </q-btn>
        <q-btn flat round dense size="sm" icon="open_in_new" class="resource-preview-action"
          :aria-label="t('htmlPreview.openTab')" @click="openTab">
          <q-tooltip>{{ t('htmlPreview.openTab') }}</q-tooltip>
        </q-btn>
        <q-btn flat round dense size="sm" icon="download" class="resource-preview-action"
          :aria-label="t('htmlPreview.download', { name: filename })" @click="downloadSource">
          <q-tooltip>{{ t('htmlPreview.download', { name: filename }) }}</q-tooltip>
        </q-btn>
        <q-btn flat round dense size="sm" icon="content_copy" class="resource-preview-action"
          :aria-label="t('common.copy')" @click="copySource">
          <q-tooltip>{{ t('common.copy') }}</q-tooltip>
        </q-btn>
      </template>
    </ResourcePreviewBlock>
  </div>
  <section v-else class="html-preview" @click.stop>
    <div class="html-toolbar">
      <span class="html-label">
        <q-icon name="html" size="16px" />
        {{ t('htmlPreview.title') }}
      </span>
      <div class="html-actions">
        <q-btn v-if="!streaming" outline dense no-caps size="sm" icon="open_in_new" color="primary"
          :label="t('common.open')" :aria-label="t('htmlPreview.openTab')" @click.stop="openTab">
          <q-tooltip>{{ t('htmlPreview.openTab') }}</q-tooltip>
        </q-btn>
        <q-btn v-if="!streaming" outline dense no-caps size="sm" icon="download" color="primary"
          :label="t('common.download')" :aria-label="t('htmlPreview.download', { name: filename })"
          @click.stop="downloadSource" />
        <q-btn outline color="primary"
          dense
          no-caps
          size="sm"
          icon="content_copy"
          :label="t('common.copyShort')"
          :aria-label="t('common.copy')"
          @click.stop="copySource"
        >
          <q-tooltip>{{ t('common.copy') }}</q-tooltip>
        </q-btn>
      </div>
    </div>
    <iframe ref="frame"
      class="html-frame"
      :style="{ height: frameHeight + 'px', maxHeight: manualHeight === null ? '100cqh' : 'none' }"
      sandbox="allow-scripts"
      referrerpolicy="no-referrer"
      loading="lazy"
      :title="t('htmlPreview.frameTitle')"
      :srcdoc="graphic || previewDocument"
    />
    <div v-if="!graphic && containsForm" class="form-notice">
      <q-icon name="shield" size="14px" />
      {{ t('htmlPreview.formNotice') }}
    </div>
    <HeightResizeHandle :height="visibleHeight" :limits="limits" :label="t('htmlPreview.resize')"
      @resize="manualHeight = $event" @reset="manualHeight = null" />
  </section>
</template>

<script setup lang="ts">
import { computed, ref, useTemplateRef, watch } from 'vue'
import { copyToClipboard, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { sanitizePreviewHtml } from '../sanitizeHtml'
import { htmlPreviewMode } from '../htmlPreviewMode'
import { queuePreview } from '../previewQueue'
import ResourcePreviewBlock from './ResourcePreviewBlock.vue'
import HeightResizeHandle from './HeightResizeHandle.vue'
import { isolatedBrowserResourceUrl, saveBlobAsResource } from '../resourceViewer'

const props = withDefaults(defineProps<{
  content: string
  filename?: string
  streaming?: boolean
  thumbnail?: (signal: AbortSignal) => Promise<Blob>
  renderGraphic?: (html: string, dark: boolean) => Promise<string>
}>(), { filename: 'index.html', streaming: false })
const $q = useQuasar()
const { t } = useI18n()

const mode = computed(() => htmlPreviewMode(props.content))
const graphic = ref('')
const preparing = ref(false)
watch([mode, () => props.content, () => props.streaming, () => $q.dark.isActive], async ([kind, source, streaming, dark], _, cleanup) => {
  graphic.value = ''
  preparing.value = false
  if (streaming || !props.renderGraphic || kind === 'static') return
  // A CDN reference may become a local dependency in the isolated viewer.
  if (kind !== 'graphic' && !/\bthree\b/i.test(source)) return
  let cancelled = false
  cleanup(() => { cancelled = true })
  preparing.value = true
  try {
    const frame = await props.renderGraphic(source, dark)
    if (!cancelled) graphic.value = frame
  } catch {
    // Keep the original downloadable attachment if the local renderer is unavailable.
  } finally {
    if (!cancelled) preparing.value = false
  }
}, { immediate: true })
const containsForm = computed(() => /<(?:form|input|select|textarea|button)\b/i.test(props.content))
const preview = ref<HTMLElement>()
const image = ref('')
const failed = ref(false)
const attempt = ref(0)

watch([preview, () => props.thumbnail, () => props.streaming, preparing, attempt], ([target, load, streaming, loading], _, cleanup) => {
  image.value = ''
  failed.value = false
  if (!target || !load || streaming || loading) return
  const controller = new AbortController()
  const { signal } = controller
  const observer = new IntersectionObserver(entries => {
    if (!entries.some(entry => entry.isIntersecting)) return
    observer.disconnect()
    void queuePreview(() => load(signal), signal).then(blob => {
      if (!signal.aborted) image.value = URL.createObjectURL(blob)
    }).catch(() => {
      if (!signal.aborted) failed.value = true
    })
  })
  observer.observe(target)
  cleanup(() => {
    observer.disconnect()
    controller.abort()
    if (image.value) URL.revokeObjectURL(image.value)
  })
}, { flush: 'post' })

function downloadSource(): void {
  saveBlobAsResource(new Blob([props.content], { type: 'application/octet-stream' }), props.filename)
}

async function openTab(): Promise<void> {
  const tab = window.open('about:blank', '_blank')
  try {
    if (!tab) throw new Error('Popup blocked')
    tab.opener = null
    const source = new Blob([props.content], { type: 'text/html;charset=utf-8' })
    const url = await isolatedBrowserResourceUrl(source, 'text/html', props.filename)
    if (tab.closed) {
      URL.revokeObjectURL(url)
      return
    }
    window.setTimeout(() => URL.revokeObjectURL(url), 60_000)
    tab.location.replace(url)
  } catch {
    tab?.close()
    $q.notify({ type: 'negative', message: t('htmlPreview.openError') })
  }
}

const frame = useTemplateRef<HTMLIFrameElement>('frame')
const limits = [40, 2400] as const
const measuredHeight = ref(480)
const visibleHeight = ref(480)
const manualHeight = ref<number | null>(null)
const frameHeight = computed(() => manualHeight.value ?? Math.max(graphic.value ? 480 : limits[0], measuredHeight.value))
watch(() => props.content, () => {
  manualHeight.value = null
  measuredHeight.value = 480
})
watch(frame, (element, _, cleanup) => {
  if (!element) return
  const observer = new ResizeObserver(() => { visibleHeight.value = element.offsetHeight })
  observer.observe(element)
  cleanup(() => observer.disconnect())
  function resize(event: MessageEvent) {
    if (!element?.contentWindow || event.source !== element.contentWindow || event.data?.type !== 'galaris-app-height') return
    const height = event.data.height
    if (Number.isFinite(height) && height > 0) measuredHeight.value = Math.ceil(height)
  }
  window.addEventListener('message', resize)
  cleanup(() => window.removeEventListener('message', resize))
})

// Static previews only allow this measurement script. Interactive documents
// already report their body height through the same message.
const measureHeight = `new ResizeObserver(() => parent.postMessage({
  type: 'galaris-app-height', height: document.body.scrollHeight
}, '*')).observe(document.body)`
const previewDocument = computed(() => {
  const nonce = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('')
  const foreground = $q.dark.isActive ? '#e6e9ef' : '#20242c'
  const background = $q.dark.isActive ? '#202329' : '#ffffff'
  const surface = $q.dark.isActive ? '#2b3037' : '#f5f7fa'
  const border = $q.dark.isActive ? '#4a515c' : '#d8dde6'
  const content = sanitizePreviewHtml(props.content)
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-${nonce}'; img-src https: data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"><meta name="viewport" content="width=device-width,initial-scale=1"><style>html{color-scheme:${$q.dark.isActive ? 'dark' : 'light'}}*{box-sizing:border-box}body{margin:0;padding:14px;color:${foreground};background:${background};font:14px/1.5 system-ui,-apple-system,sans-serif;overflow-wrap:anywhere}img{display:block;max-width:100%;height:auto;margin:8px auto;border-radius:6px}table{width:100%;border-collapse:collapse}th,td{padding:6px 8px;border:1px solid ${border};text-align:left}pre,code{font-family:ui-monospace,monospace}pre{padding:9px;overflow:auto;background:${surface};border-radius:6px}blockquote{margin:8px 0;padding-left:10px;border-left:3px solid ${border}}form{display:grid;gap:10px;padding:10px;background:${surface};border:1px solid ${border};border-radius:7px}label{display:grid;gap:4px;font-weight:600}input,select,textarea,button{max-width:100%;padding:7px 9px;color:${foreground};background:${background};border:1px solid ${border};border-radius:5px;font:inherit}button{width:max-content;cursor:default}a{color:#3f8fe5}</style></head><body>${content}<script nonce="${nonce}">${measureHeight}\x3C/script></body></html>`
})

async function copySource(): Promise<void> {
  try {
    await copyToClipboard(props.content)
    $q.notify({ type: 'positive', message: t('common.copied'), timeout: 2_000, position: 'top-right' })
  } catch {
    $q.notify({ type: 'negative', message: t('common.copyError'), timeout: 2_000, position: 'top-right' })
  }
}
</script>

<style scoped>
.html-preview { margin: 8px 0 16px; background: #fff; border: 1px solid rgba(53, 69, 94, .16); border-radius: 8px; }
.html-toolbar { border-radius: 7px 7px 0 0; }
.html-frame:has(+ .height-resizer), .form-notice { border-radius: 0 0 7px 7px; }
.html-toolbar { display: flex; flex-wrap: wrap; min-height: 32px; align-items: center; justify-content: flex-start; gap: 6px; padding: 6px 9px; color: #657184; background: #f0f3f7; border-bottom: 1px solid rgba(53, 69, 94, .1); }
.html-label { display: inline-flex; align-items: center; gap: 5px; }
.html-label { font-size: .68rem; font-weight: 650; letter-spacing: .035em; text-transform: uppercase; }
.html-actions { margin-inline-start: auto; display: flex; justify-content: flex-end; flex-wrap: wrap; align-items: center; gap: 6px; }
.html-actions :deep(.q-btn) { min-height: 28px; padding: 3px 7px; }
.html-frame { display: block; width: 100%; border: 0; background: #fff; }
.form-notice { display: flex; align-items: center; gap: 5px; padding: 5px 9px; color: #7a8493; background: #f7f8fa; border-top: 1px solid rgba(53, 69, 94, .09); font-size: .62rem; }
:global(body.body--dark) .html-preview { background: #202329; border-color: rgba(255, 255, 255, .12); }
:global(body.body--dark) .html-toolbar { color: #abb6c6; background: #2d323a; border-bottom-color: rgba(255, 255, 255, .09); }
:global(body.body--dark) .html-frame { background: #202329; }
:global(body.body--dark) .form-notice { color: #9ca8b8; background: #292d33; border-top-color: rgba(255, 255, 255, .08); }
</style>
