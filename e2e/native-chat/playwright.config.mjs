import { defineConfig } from '@playwright/test'
import base from '../playwright.config.mjs'

const profile = process.env.NATIVE_CHAT_PROFILE

export default defineConfig({
  ...base,
  testDir: '.',
  testMatch: {
    composer: 'composer.spec.mjs',
    pwa: 'pwa.spec.mjs',
    'plugin-lifecycle': 'plugin-lifecycle.spec.mjs',
    'plugin-document-editor': 'plugin-document-editor.spec.mjs',
    'switch-role': 'switch-role.spec.mjs',
    'document-attachment': 'document-attachment.spec.mjs',
    'document-files': 'document-files.spec.mjs',
    'document-navigation-race': 'document-navigation-race.spec.mjs',
    'document-text-save': 'document-text-save.spec.mjs',
    'document-library-ui': 'document-library-ui.spec.mjs',
    'document-personal-folders': 'document-personal-folders.spec.mjs',
    'goal-dictation': 'goal-dictation.spec.mjs',
    'process-choice': 'process-choice.spec.mjs',
    'task-approval': 'task-approval.spec.mjs',
    'room-create': 'room-create.spec.mjs',
    'agent-edit': 'agent-edit.spec.mjs',
    'agent-codex-roundtrip': 'agent-codex-roundtrip.spec.mjs',
    'agent-team-consultation': 'agent-team-consultation.spec.mjs',
    'agent-team-connections': 'agent-team-consultation.spec.mjs',
    'deep-history': 'deep-history.spec.mjs',
    'deep-live': 'deep-live.spec.mjs',
    emoji: 'emoji.spec.mjs',
  }[profile] ?? 'chat.spec.mjs',
  projects: base.projects.filter(project => project.name === 'chromium'),
  use: {
    ...base.use, locale: 'en-US', trace: 'off',
    ...(profile === 'goal-dictation' ? {
      launchOptions: { args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'] },
    } : {}),
  },
})
