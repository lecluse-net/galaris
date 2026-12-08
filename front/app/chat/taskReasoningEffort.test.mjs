import assert from 'node:assert/strict'
import test from 'node:test'
import { loadTypescript } from '../../test-support/load-typescript.mjs'

for (const [usesNativeWork, accepted, literal] of [[true, '@work', '@task'], [false, '@task', '@work']]) test(`only ${accepted} is treated as Work intent in this backend mode`, () => {
  const { hasWorkDirective, visibleMessageText } = loadTypescript(new URL('./messageDirectives.ts', import.meta.url), {
    '@/core/api': { usesNativeWork },
  })
  assert.equal(hasWorkDirective(`${accepted} Analyse ce rapport`), true)
  assert.equal(hasWorkDirective(`${literal} Analyse ce rapport`), false)
  assert.equal(hasWorkDirective(`Destinataire prénom${accepted}.example`), false)
  assert.equal(
    visibleMessageText(`${accepted} @effort Analyse ce rapport`),
    'Analyse ce rapport',
  )
  assert.equal(
    visibleMessageText('@eff @effort Analyse ce rapport'),
    'Analyse ce rapport',
  )
  assert.equal(visibleMessageText(`Mention littérale ${literal}`), `Mention littérale ${literal}`)
})
