import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import ts from 'typescript'
import { localeCatalogs } from '../core/util/composition/vite/localeCatalogs.ts'
import { selectCatalogLocale } from '../core/util/composition/vite/catalogData.ts'
import { deepMergeMessages } from '../core/i18n/merge.ts'

function evaluate(file, source = readFileSync(file, 'utf8')) {
  const output = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText
  const exports = {}
  new Function('exports', 'require', output)(exports, path => evaluate(join(dirname(file), path + '.ts')))
  return exports
}

function catalogs(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const file = join(directory, entry.name)
    return entry.isDirectory() ? catalogs(file) : entry.name === 'i18n.ts' ? [file] : []
  })
}

test('unsupported catalog shapes and missing locales fail explicitly', () => {
  assert.throws(() => selectCatalogLocale({ en: {} }, 'i18n.ts', 'fr'), /missing locale fr/)
  for (const invalid of [null, 'data', { en: [] }]) {
    assert.throws(() => selectCatalogLocale(invalid, 'i18n.ts', 'en'), /Invalid catalog/)
  }
})

test('the synchronous fallback and lazy assets preserve every shipped message, including shared constants', () => {
  const root = fileURLToPath(new URL('..', import.meta.url))
  const files = ['app', 'core', 'bridge'].flatMap(layer => catalogs(join(root, layer))).sort()
  const modules = files.map(file => evaluate(file).default)
  const plugin = localeCatalogs()
  plugin.configResolved({ root, command: 'build' })
  for (const locale of ['en', 'fr', 'zh']) {
    const expected = evaluate(join(root, `core/i18n/locales/${locale}.ts`)).default
    for (const full of modules) {
      if (locale === 'zh') deepMergeMessages(expected, full.en)
      deepMergeMessages(expected, full[locale])
    }
    const watched = new Set()
    const assets = []
    const source = plugin.load.call({
      addWatchFile: file => watched.add(file),
      emitFile: asset => assets.push(asset),
    }, plugin.resolveId(`virtual:galaris-locale-${locale}`))
    for (const file of files) assert.ok(watched.has(file), `Missing ${locale} input: ${file}`)
    if (locale === 'en') {
      assert.equal(assets.length, 0)
      assert.deepEqual(evaluate('en.ts', source).default, expected)
    } else {
      assert.equal(assets.length, 1)
      assert.equal(assets[0].name, `locale-${locale}.json`)
      assert.deepEqual(JSON.parse(assets[0].source), expected)
    }
  }
})
