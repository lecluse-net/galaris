<template>
  <div v-if="message.html_body" class="row items-center q-gutter-xs q-my-sm">
    <q-btn dense no-caps color="primary" :icon="plain ? 'html' : 'notes'"
      :label="t(plain ? 'webmail.richView' : 'webmail.plainView')" @click="plain = !plain" />
    <q-btn v-if="!plain && remote" dense no-caps color="primary" icon="image"
      :label="t(images ? 'webmail.hideImages' : 'webmail.loadImages')" @click="images = !images" />
  </div>
  <template v-if="plain || !message.html_body">
    <div class="mail-text">{{ text[0] }}</div>
    <div v-if="history && text[1]" class="mail-text q-pl-sm text-grey">{{ text[1] }}</div>
    <q-btn v-if="message.next_body_offset != null" color="primary" no-caps :label="t('webmail.more')" :loading="loading" @click="emit('more')" />
  </template>
  <iframe v-else ref="frame" class="mail-html" :title="t('webmail.body')" :srcdoc="page"
    sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox" referrerpolicy="no-referrer"
    :style="{ height: height + 'px' }" @load="observe" />
  <q-btn v-if="plain || !message.html_body ? !!text[1] : quoted" flat dense round icon="more_horiz"
    :aria-expanded="history" :aria-label="t('webmail.history')" @click="history = !history">
    <q-tooltip>{{ t('webmail.history') }}</q-tooltip>
  </q-btn>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import DOMPurify from 'dompurify'
import { webmail, type Message, type Preferences } from '../../services/webmail'
import { splitHistory } from './reading'

const props = defineProps<{ message: Message; accountId: number; preferences: Preferences; loading: boolean }>()
const emit = defineEmits<{ more: [] }>()
const { t } = useI18n()
const plain = ref(props.preferences.textOnly)
const images = ref(props.preferences.external)
watch(() => props.preferences.textOnly, value => { plain.value = value })
watch(() => props.preferences.external, value => { images.value = value })
const history = ref(false)
const text = computed(() => splitHistory(props.message.body))
const frame = ref<HTMLIFrameElement>()
const height = ref(120)
let observer: ResizeObserver | undefined
function observe() {
  observer?.disconnect()
  const body = frame.value?.contentDocument?.body
  if (!body) return
  observer = new ResizeObserver(() => { height.value = Math.min(30000, Math.ceil(body.getBoundingClientRect().height) + 4) })
  observer.observe(body)
}
onBeforeUnmount(() => observer?.disconnect())

const inline = shallowRef(new Map<string, string>())
const resource = (id: string) => id.replace(/^cid:/i, '').replace(/^<|>$/g, '')
const safeCss = /^(?:(?:background-)?color|font(?:-size|-family|-weight|-style)?|line-height|text-(?:align|decoration)|vertical-align|padding(?:-\w+)?|margin(?:-\w+)?|border(?:-\w+)?|width|max-width|height|white-space)$/
const content = computed(() => {
  // A template has an inert document. Strip all fetch attributes before
  // sanitizing, and restore only individually approved image sources.
  const source = document.createElement('template')
  source.innerHTML = props.message.html_body ?? ''
  const sources: string[] = []
  for (const element of source.content.querySelectorAll('*')) {
    if (element.localName === 'img') {
      sources.push(element.getAttribute('src') ?? '')
      element.setAttribute('data-mail-index', String(sources.length - 1))
    } else element.removeAttribute('data-mail-index')
    for (const attr of ['src','srcset','background','poster','xlink:href','ping']) element.removeAttribute(attr)
  }
  const clean = DOMPurify.sanitize(source.innerHTML, {
    RETURN_DOM_FRAGMENT: true, ALLOW_DATA_ATTR: false, ALLOW_ARIA_ATTR: false,
    ALLOWED_TAGS: 'a img p br hr span div center h1 h2 h3 h4 h5 h6 strong em b i s u small sup sub pre code blockquote ul ol li table tr th td tbody thead tfoot caption'.split(' '),
    ALLOWED_ATTR: 'href title alt style rowspan colspan width height align bgcolor data-mail-index'.split(' '),
  }) ?? document.createDocumentFragment()
  let remote = false
  let quoted = false
  const ids = new Set<string>()
  for (const el of clean.querySelectorAll<HTMLElement>('*')) {
    const declarations = Array.from(el.style).map(name => [name, el.style.getPropertyValue(name)] as const)
    el.removeAttribute('style')
    for (const [name, value] of declarations) {
      if (safeCss.test(name) && !/url|image|var\(|\\|@/i.test(value)) el.style.setProperty(name, value)
    }
    const href = el.getAttribute('href') ?? ''
    el.removeAttribute('href')
    if (el.localName === 'a' && /^(https?:\/\/|mailto:)/i.test(href)) {
      el.setAttribute('href', href)
      el.setAttribute('target', '_blank')
      el.setAttribute('rel', 'noopener noreferrer')
    }
    if (el.localName === 'blockquote' && clean.firstElementChild !== el) {
      quoted = true
      el.className = 'history'
    }
    if (el.localName !== 'img') continue
    const src = sources[Number(el.getAttribute('data-mail-index'))] ?? ''
    if (/^https:\/\//i.test(src)) remote = true
    if (/^cid:/i.test(src)) ids.add(resource(src))
  }
  return { clean, sources, remote, quoted, ids }
})
const remote = computed(() => content.value.remote)
const quoted = computed(() => content.value.quoted)
watch([content, plain], async ([doc, disabled], _, cleanup) => {
  const request = new AbortController()
  const urls = new Map<string, string>()
  inline.value = urls
  cleanup(() => { request.abort(); for (const url of urls.values()) URL.revokeObjectURL(url) })
  if (disabled || !doc.ids.size) return
  let remaining = 20 * 1024 * 1024
  for (const part of props.message.attachments) {
    const id = resource(part.content_id ?? '')
    if (!doc.ids.has(id) || !/^image\/(?:png|gif|jpe?g|webp)$/i.test(part.media_type ?? '') ||
        part.size > remaining || urls.size >= 20) continue
    remaining -= part.size
    try {
      const file = await webmail.file(props.accountId, props.message.ref, part, request.signal)
      if (request.signal.aborted) return
      if (!urls.has(id)) urls.set(id, URL.createObjectURL(file))
    } catch { if (request.signal.aborted) return }
  }
  inline.value = new Map(urls)
}, { immediate: true })

const page = computed(() => {
  const container = document.createElement('template')
  container.content.append(content.value.clean.cloneNode(true))
  for (const img of container.content.querySelectorAll('img')) {
    const src = content.value.sources[Number(img.dataset.mailIndex)] ?? ''
    img.removeAttribute('data-mail-index')
    const url = /^cid:/i.test(src) ? inline.value.get(resource(src)) : images.value && /^https:\/\//i.test(src) ? src : null
    if (url) img.setAttribute('src', url)
    else img.replaceWith(img.alt)
  }
  const policy = "default-src 'none'; script-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'; img-src blob:" + (images.value ? ' https:' : '')
  return '<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer"><meta http-equiv="Content-Security-Policy" content="' +
    policy + '"><style>body{display:flow-root;margin:0;font:15px/1.6 system-ui;overflow-wrap:anywhere}img,table{max-width:100%}img{height:auto}pre{white-space:pre-wrap}' +
    (history.value ? '' : '.history{display:none!important}') + '</style><body>' + container.innerHTML + '</body>'
})
</script>
<style scoped>
.mail-text { white-space: pre-wrap; line-height: 1.65; }
.mail-html { display: block; width: 100%; border: 0; background: white; color-scheme: light; }
</style>
