import { documentAttachment as fixture, png } from './document-attachment-fixture.mjs'

const origin = 'http://localhost:8484'
const login = await fetch(`${origin}/api/auth/login-json`, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  signal: AbortSignal.timeout(20000),
  body: JSON.stringify({ email: process.env.NATIVE_CHAT_TEST_EMAIL, password: process.env.NATIVE_CHAT_TEST_PASSWORD }),
})
if (login.status !== 200) throw new Error(`Synthetic Document uploader login returned ${login.status}`)
const body = new FormData()
body.append('file', new Blob([png], { type: 'image/png' }), fixture.imageName)
const response = await fetch(`${origin}/api/documents/${fixture.document}/attachments`, {
  method: 'POST', headers: { Authorization: `Bearer ${(await login.json()).access_token}` },
  body, signal: AbortSignal.timeout(20000),
})
if (response.status !== 201) throw new Error(`Synthetic Document upload returned ${response.status}`)
process.stdout.write((await response.json()).id)
