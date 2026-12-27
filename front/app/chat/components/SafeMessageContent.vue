<template>
  <div class="safe-message-content">
    <template v-for="(block, index) in blocks" :key="index">
      <div
        v-if="block.kind === 'markdown'"
        class="markdown-block"
        :class="{ 'markdown-block--identified': block.copyable }"
        @click="onMarkdownClick($event, block.copyable)"
      >
        <div v-if="block.copyable" class="markdown-toolbar">
          <span class="markdown-label">
            <q-icon name="description" size="15px" />
            {{ t('codeEditor.language.markdown') }}
          </span>
          <q-btn outline color="primary"

            dense
            no-caps
            size="sm"
            icon="content_copy"
            :label="t('common.copyShort')"
            :aria-label="t('common.copy')"
            class="markdown-copy"
            @click.stop="copyMarkdown(block.text)"
          >
            <q-tooltip>{{ t('common.copy') }}</q-tooltip>
          </q-btn>
        </div>
        <div :class="{ 'markdown-rendered': block.copyable }">
          <Markdown :content="block.text" :preview-file="previewFile" @vue:mounted="enlargeRenderedEmojis" @vue:updated="enlargeRenderedEmojis" />
        </div>
      </div>
      <img v-else-if="block.kind === 'svg'" class="message-svg" :src="block.src" :alt="block.alt">
      <HtmlPreview v-else-if="block.kind === 'html'" :content="block.text" :filename="block.filename"
        :streaming="streaming" :thumbnail="block.thumbnail" :render-graphic="renderGraphic" />
      <component v-else :is="foldJavascript && block.language === 'javascript' ? 'details' : 'div'"
        class="source-code" @click.stop>
        <summary v-if="foldJavascript && block.language === 'javascript'">JavaScript</summary>
        <CodeEditor
          :model-value="block.text"
          :language="block.language"
          :label="block.label"
          readonly
          :show-error="false"
          :visible-lines="12"
        />
      </component>
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, shallowRef, watch, type VNode } from 'vue'
import { copyToClipboard, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { CodeEditor, HtmlPreview, Markdown, svgImage } from '@/core/util'
import { renderGraphic } from '@/core/util/composition/graphicPreview'
import { enlargeMessageEmojis } from '../messageEmojis'
import { chatService } from '../services/chatService'

type CodeLanguage =
  | 'json'
  | 'yaml'
  | 'xml'
  | 'markdown'
  | 'text'
  | 'javascript'
  | 'typescript'
  | 'python'
  | 'sql'
  | 'html'
  | 'css'

interface MarkdownBlock {
  kind: 'markdown'
  text: string
  copyable: boolean
}

interface CodeBlock {
  kind: 'code'
  text: string
  language: CodeLanguage
  label: string
}

interface HtmlBlock {
  embedded?: boolean
  thumbnail?: (signal: AbortSignal) => Promise<Blob>
  filename?: string
  kind: 'html'
  text: string
}

type ContentBlock = MarkdownBlock | HtmlBlock | CodeBlock | { kind: 'svg'; src: string; alt: string }

const props = withDefaults(defineProps<{
  roomId?: string
  messageId?: string | null
  viewerAgentId?: number | null
  content: string
  markdownSource?: boolean
  foldJavascript?: boolean
  streaming?: boolean
  previewFile?: (uri: string) => void
}>(), {
  markdownSource: false,
  streaming: false,
})
const $q = useQuasar()
const { t } = useI18n()

const languageAliases: Record<string, CodeLanguage> = {
  css: 'css',
  htm: 'html',
  html: 'html',
  js: 'javascript',
  javascript: 'javascript',
  json: 'json',
  jsonc: 'json',
  md: 'markdown',
  markdown: 'markdown',
  py: 'python',
  python: 'python',
  sql: 'sql',
  ts: 'typescript',
  typescript: 'typescript',
  vue: 'html',
  xml: 'xml',
  yaml: 'yaml',
  yml: 'yaml',
}

function codeBlock(text: string, requestedLanguage = ''): CodeBlock {
  const normalizedLanguage = requestedLanguage.trim().toLowerCase()
  const language = languageAliases[normalizedLanguage] ?? 'text'
  return {
    kind: 'code',
    text,
    language,
    label: normalizedLanguage && language === 'text' ? normalizedLanguage : '',
  }
}

function rawJsonBlock(content: string): CodeBlock | null {
  const trimmed = content.trim()
  if (!trimmed.startsWith('{') && !trimmed.startsWith('[')) return null

  try {
    const value = JSON.parse(trimmed) as unknown
    return codeBlock(JSON.stringify(value, null, 2), 'json')
  } catch {
    return null
  }
}

function rawHtmlBlock(content: string): HtmlBlock | null {
  const trimmed = content.trim()
  if (!/^<!doctype\s+html\b|^<(?:html|body|main|section|article|div|form|table|figure|img|script|h[1-6])\b/i.test(trimmed)) return null
  return { kind: 'html', text: trimmed }
}

function contentBlocks(content: string): ContentBlock[] {
  const json = rawJsonBlock(content)
  if (json) return [json]
  if (props.markdownSource) return [codeBlock(content, 'markdown')]
  const html = rawHtmlBlock(content)
  if (html) return [html]

  // An unfenced interactive fragment can follow an introductory paragraph.
  // Keep even unfinished script bodies out of Markdown during streaming.
  const start = content.search(/^[ \t]*<(?:div|script|style|html|!doctype html)\b/im)
  if (start > 0 && !/^[ \t]*(?:`{3,}|~{3,})/m.test(content.slice(0, start))) {
    const fragment = content.slice(start)
    if (/<script\b/i.test(fragment)) {
      const end = fragment.search(/(?<=<\/script>)[ \t]*\r?\n\s*\n(?=[^\s<])/i)
      const split = end >= 0 && !/<script\b/i.test(fragment.slice(end)) ? end : fragment.length
      return [
        ...contentBlocks(content.slice(0, start)),
        { kind: 'html', text: fragment.slice(0, split), embedded: true },
        ...contentBlocks(fragment.slice(split)),
      ]
    }
  }

  const result: ContentBlock[] = []
  const markdownLines: string[] = []
  const codeLines: string[] = []
  let fenceCharacter = ''
  let fenceLength = 0
  let fenceLanguage = ''

  const appendMarkdown = (text: string): void => {
    if (text.trim()) result.push({ kind: 'markdown', text, copyable: false })
  }
  const flushMarkdown = (): void => {
    // Keep standalone drawings intact before Markdown interprets indentation and blank lines.
    const text = markdownLines.join('\n')
    let offset = 0
    for (const match of text.matchAll(/^[ \t]*<svg(?=[\s>])[\s\S]*?<\/svg\s*>/gim)) {
      appendMarkdown(text.slice(offset, match.index))
      const image = svgImage(document, match[0])
      result.push(image ? { kind: 'svg', src: image.src, alt: image.alt } : codeBlock(match[0], 'xml'))
      offset = match.index + match[0].length
    }
    appendMarkdown(text.slice(offset))
    markdownLines.length = 0
  }
  const flushCode = (): void => {
    const text = codeLines.join('\n')
    const normalizedLanguage = fenceLanguage.trim().toLowerCase()
    if (['markdown', 'md'].includes(normalizedLanguage)) {
      result.push({ kind: 'markdown', text, copyable: true })
    } else if (['html', 'htm'].includes(normalizedLanguage)) {
      const previous = result[result.length - 1]
      const filename = previous?.kind === 'markdown'
        ? previous.text.match(/`([\p{L}\p{N}_-][\p{L}\p{N}_. -]{0,100}\.html?)`/iu)?.[1]
        : undefined
      result.push({ kind: 'html', text, filename })
    } else {
      result.push(codeBlock(text, fenceLanguage))
    }
    codeLines.length = 0
    fenceCharacter = ''
    fenceLength = 0
    fenceLanguage = ''
  }

  for (const line of content.split('\n')) {
    if (!fenceCharacter) {
      const openingFence = /^\s{0,3}(`{3,}|~{3,})\s*([^\s`]*)?.*$/.exec(line)
      if (!openingFence) {
        markdownLines.push(line)
        continue
      }

      flushMarkdown()
      const marker = openingFence[1] ?? '```'
      fenceCharacter = marker[0] ?? '`'
      fenceLength = marker.length
      fenceLanguage = openingFence[2] ?? ''
      continue
    }

    const closingFence = new RegExp(`^\\s{0,3}${fenceCharacter}{${fenceLength},}\\s*$`)
    if (closingFence.test(line)) {
      flushCode()
    } else {
      codeLines.push(line)
    }
  }

  if (fenceCharacter) flushCode()
  flushMarkdown()
  return result
}

// Coalesce only an actively growing response. Replacements and terminal text
// bypass the timer, so interruption, restart and completion cannot lose text.
const displayedContent = shallowRef(props.content)
let renderTimer: ReturnType<typeof setTimeout> | undefined
function flushContent(): void {
  if (renderTimer !== undefined) clearTimeout(renderTimer)
  renderTimer = undefined
  displayedContent.value = props.content
}
watch([() => props.content, () => props.streaming], () => {
  if (!props.streaming || !displayedContent.value || !props.content.startsWith(displayedContent.value)) flushContent()
  else if (renderTimer === undefined) renderTimer = setTimeout(flushContent, 50)
}, { flush: 'sync' })
onBeforeUnmount(() => { if (renderTimer !== undefined) clearTimeout(renderTimer) })
const blocks = computed<ContentBlock[]>(() => {
  const result = contentBlocks(displayedContent.value)
  const { roomId, messageId, viewerAgentId } = props
  if (roomId && messageId && !props.streaming) {
    let ordinal = 0
    for (const block of result) {
      if (block.kind !== 'html' || block.embedded) continue
      const index = ordinal++
      block.thumbnail = signal => chatService.htmlThumbnail(roomId, messageId, index, viewerAgentId ?? null, signal)
    }
  }
  return result
})

function enlargeRenderedEmojis(vnode: VNode): void {
  if (vnode.el instanceof HTMLElement) enlargeMessageEmojis(vnode.el)
}

function onMarkdownClick(event: MouseEvent, identified: boolean): void {
  if (identified) event.stopPropagation()
}

async function copyMarkdown(content: string): Promise<void> {
  try {
    await copyToClipboard(content)
    $q.notify({ type: 'positive', message: t('common.copied'), timeout: 2_000, position: 'top-right' })
  } catch {
    $q.notify({ type: 'negative', message: t('common.copyError'), timeout: 2_000, position: 'top-right' })
  }
}
</script>

<style scoped>
.safe-message-content {
  width: 100%;
  min-width: 0;
  max-width: 100%;
  overflow-wrap: anywhere;
}

.safe-message-content:has(> .html-preview) { display: flow-root; }

.markdown-block,
.markdown-rendered,
.safe-message-content :deep(.markdown-content) {
  min-width: 0;
  max-width: 100%;
}

.safe-message-content :deep(.markdown-content a) {
  overflow-wrap: anywhere;
  word-break: break-word;
}

.safe-message-content :deep(.markdown-content table) {
  display: block;
  max-width: 100%;
  overflow-x: auto;
}

.safe-message-content :deep(.markdown-content pre) {
  max-width: 100%;
}

.safe-message-content :deep(.chat-message-emoji) {
  display: inline-block;
  margin-inline: .015em;
  font-size: 1.6em;
  line-height: 1;
  vertical-align: -.17em;
}

.message-svg,
.safe-message-content :deep(.markdown-content img) {
  display: block;
  width: auto;
  max-width: 100%;
  height: auto;
  object-fit: contain;
  border-radius: 8px;
}

.source-code {
  margin: 8px 0;
}
.source-code > summary { cursor: pointer; font-size: .8rem; }

.markdown-block--identified {
  margin: 8px 0;
  overflow: hidden;
  background: var(--chat-surface-raised, #fbfcfe);
  border: 1px solid var(--chat-border-strong, rgba(53, 69, 94, .14));
  border-radius: 8px;
}

.markdown-toolbar {
  display: flex;
  min-height: 31px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 2px 5px 2px 9px;
  color: var(--chat-text-muted, #657184);
  background: var(--chat-surface-soft, #f0f3f7);
  border-bottom: 1px solid var(--chat-border, rgba(53, 69, 94, .1));
}

.markdown-label {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: .68rem;
  font-weight: 650;
  letter-spacing: .035em;
  text-transform: uppercase;
}

.markdown-copy {
  min-height: 25px;
  color: var(--chat-text-muted, #657184);
  font-size: .68rem;
}

.markdown-rendered {
  padding: 8px 10px;
}

.safe-message-content :deep(.markdown-content > :first-child) {
  margin-top: 0;
}

.safe-message-content :deep(.markdown-content > :last-child) {
  margin-bottom: 0;
}

</style>
