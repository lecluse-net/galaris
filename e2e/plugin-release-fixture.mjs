import { createHash, createPrivateKey, sign } from "node:crypto"
import { execFileSync } from "node:child_process"
import { expect } from '@playwright/test'

export const qualificationEditor = {
  code: 'synthetic.revision-editor',
  label: /Éditeur de qualification|Qualification editor/,
}

export async function loginPluginOwner(page, owner) {
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  await page.locator('input[type=email]').fill(owner.email)
  await page.locator('input[type=password]').fill(owner.password)
  const authenticated = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
  await page.locator('button[type=submit]').click()
  const response = await authenticated
  expect(response.status()).toBe(200)
  return (await response.json()).access_token
}

// The private key belongs only to the disposable test publisher.
export function signedEditor(version, codec = 'png') {
  const { code } = qualificationEditor
  const label = { en: 'Qualification editor', fr: 'Éditeur de qualification' }
  const key = createPrivateKey({
    format: 'der', type: 'pkcs8',
    key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), Buffer.alloc(32, 39)]),
  })
  const definition = Buffer.from(JSON.stringify({ codec }))
  const editor = Buffer.from(`export function createFormat({ vue }) {
    const editor = vue.defineComponent({
      props: ['source'],
      setup(props) {
        const size = vue.ref(0)
        vue.watch(() => props.source, async source => {
          if (source) size.value = (await source.load(new AbortController().signal)).size
        }, { immediate: true })
        return () => vue.h('span', 'Qualification PNG ' + size.value)
      },
    })
    return { editor, preview: editor, snapshot: async () => '' }
  }`)
  const hash = data => createHash('sha256').update(data).digest('hex')
  const manifest = Buffer.from(JSON.stringify({
    format_version: 1, code, version, label, description: label,
    minimum_galaris_version: '0.1.0', maximum_galaris_version_exclusive: '100.0.0',
    contributions: [{ family: 'document_format', code, label, contract_version: 1,
      version: 1, sha256: hash(definition), frontend_sha256: hash(editor) }],
  }))
  const files = {
    'manifest.json': manifest, 'manifest.sig': sign(null, manifest, key),
    [`backend/${code}.json`]: definition, [`frontend/${code}.mjs`]: editor,
  }
  // Use the Playwright image's standard ZIP writer with fixed timestamps.
  return execFileSync('python3', ['-c', `
import base64, io, json, sys, zipfile
output = io.BytesIO()
with zipfile.ZipFile(output, "w") as archive:
    for name, value in json.load(sys.stdin).items():
        archive.writestr(zipfile.ZipInfo(name), base64.b64decode(value))
sys.stdout.buffer.write(output.getvalue())`], {
    input: JSON.stringify(Object.fromEntries(Object.entries(files).map(([name, data]) => [name, data.toString('base64')]))),
  })
}
