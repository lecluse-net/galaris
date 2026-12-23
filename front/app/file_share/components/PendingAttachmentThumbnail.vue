<template>
  <span v-if="url" class="pending-thumbnail">
    <img :src="url" alt="" loading="lazy" @error="url = ''" />
  </span>
  <q-icon v-else class="pending-icon" :name="icon" size="17px" color="primary" />
</template>
<script setup lang="ts">
import { computed, ref, watchEffect } from 'vue'
import { browserResourceKind, queuePreview } from '@/core/util'
import { fileBrowserService } from '../services/fileBrowserService'

const { file, load, uri, agentId, mediaType, name } = defineProps<{
  load?: (signal?: AbortSignal) => Promise<Blob>
  file?: File; uri?: string; agentId?: number | null; mediaType: string; name: string
}>()
const url = ref('')
const kind = computed(() => browserResourceKind(mediaType, name))
const icon = computed(() => ({
  image: 'image', pdf: 'picture_as_pdf', audio: 'audio_file', video: 'movie', html: 'html',
  model3d: 'view_in_ar', markdown: 'article', text: 'description',
})[kind.value ?? 'text'])
watchEffect(onCleanup => {
  const controller = new AbortController()
  let objectUrl = ''
  onCleanup(() => {
    controller.abort()
    if (objectUrl) URL.revokeObjectURL(objectUrl)
    url.value = ''
  })
  void thumbnail(controller.signal).then(blob => {
    if (blob && !controller.signal.aborted) url.value = objectUrl = URL.createObjectURL(blob)
  }).catch(() => { /* Keep the fallback icon when a preview is unavailable. */ })
})

async function thumbnail(signal: AbortSignal): Promise<Blob | undefined> {
  const owner = agentId, location = uri
  if (file && kind.value === 'image') return file
  if (load && kind.value === 'image') {
    const read = load
    return queuePreview(() => read(signal), signal)
  }
  if (owner != null && location && !load && kind.value !== 'audio') {
    const image = kind.value === 'image'
    return queuePreview(async () => {
      try { return await fileBrowserService.thumbnail(owner, location, signal) }
      catch (error) {
        if (!image || signal.aborted) throw error
        return fileBrowserService.content(owner, location, true, signal, true)
      }
    }, signal)
  }
}
</script>
<style scoped>
.pending-icon { margin-inline-start: 5px; }
.pending-thumbnail { position: relative; flex: 0 0 22px; align-self: stretch; overflow: hidden; border-radius: 3px 0 0 3px; }
img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; }
</style>
