<template>
  <img v-if="url" :src="url" alt="" width="17" height="17" loading="lazy" @error="url = ''" />
  <q-icon v-else :name="icon" size="17px" color="primary" />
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
watchEffect(async onCleanup => {
  const controller = new AbortController()
  let objectUrl = ''
  onCleanup(() => {
    controller.abort()
    if (objectUrl) URL.revokeObjectURL(objectUrl)
    url.value = ''
  })
  const owner = agentId, location = uri
  let blob: Blob
  if (file && kind.value === 'image') blob = file
  else if (load && kind.value === 'image') {
    const read = load
    try { blob = await queuePreview(() => read(controller.signal), controller.signal) }
    catch { return }
  } else if (owner != null && location && !load && kind.value !== 'audio') {
    const image = kind.value === 'image'
    try {
      blob = await queuePreview(async () => {
        try { return await fileBrowserService.thumbnail(owner, location, controller.signal) }
        catch (error) {
          if (!image || controller.signal.aborted) throw error
          return fileBrowserService.content(owner, location, true, controller.signal, true)
        }
      }, controller.signal)
    } catch { return }
  } else return
  if (!controller.signal.aborted) url.value = objectUrl = URL.createObjectURL(blob)
})
</script>
<style scoped>
img { object-fit: contain; flex: none; }
</style>
