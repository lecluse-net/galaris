import { defineConfig } from '@playwright/test'
import base from '../playwright.config.mjs'

const phase = process.env.NATIVE_RELEASE_PHASE
const extraPhase = phase === 'closed-tools' || phase === 'reply' || phase === 'standard'

export default defineConfig({
  ...base,
  testDir: '.',
  testMatch: ['first-chat.spec.mjs', 'first-chat-reply.spec.mjs', 'standard-chat.spec.mjs'],
  ...(extraPhase ? {
    outputDir: `/artifacts/${phase}-results`,
    reporter: [['list'], ['html', { outputFolder: `/artifacts/${phase}-report`, open: 'never' }],
      ['junit', { outputFile: `/artifacts/${phase}-junit.xml` }],
      ['json', { outputFile: `/artifacts/${phase}-results.json` }]],
  } : {}),
  use: { ...base.use, locale: 'en-US' },
})
