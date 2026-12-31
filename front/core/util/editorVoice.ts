import type { ComputedRef, Ref } from 'vue'

/** Application-owned audio controls, independent of the HTML editing engine. */
export interface EditorVoiceControls {
  dictating: boolean
  dictationPending: boolean
  reading: boolean
  paused: boolean
  buffering: boolean
  labels: { dictate: string; finishDictation: string; processing: string; read: string; reading: string; paused: string; pause: string; resume: string; stop: string; readingControls: string }
  toggleDictation: () => void
  read: (selectedHtml?: string) => void
  togglePause: () => void
  stop: () => void
}

export interface EditorVoiceContext {
  html: () => string
  editable: () => boolean
  playbackElement: () => HTMLAudioElement | undefined
  insert: (text: string) => void
}

export interface EditorVoiceSession {
  controls: ComputedRef<EditorVoiceControls>
  error: Ref<string>
  stop: () => void
}

export type EditorVoiceProvider = (context: EditorVoiceContext) => EditorVoiceSession

// The active application module supplies personal audio; core owns only the editor port.
export let editorVoiceProvider: EditorVoiceProvider | undefined
export function configureEditorVoice(provider?: EditorVoiceProvider) {
  editorVoiceProvider = provider
}
