import { expect, test } from '@playwright/test'
import { answer, email, label, password, provider, question, readAnswer, readQuestion, receive, rooms, topicTitle } from './journey.mjs'

const approvalTitle = 'Approval to create a thematic dossier'

test('the installed assistant answers, proposes a Topic, honors rejection and resumes the same Chat for an authorized read', async ({ page, request }, info) => {
  const paths = []
  page.on('request', request => paths.push(new URL(request.url()).pathname))
  const state = async () => {
    const response = await request.get(`${provider}/fixture/state`)
    expect(response.status()).toBe(200)
    return response.json()
  }
  try {
    await page.goto('/user/login')
    await page.getByLabel('Email', { exact: true }).fill(email)
    await page.getByLabel('Password', { exact: true }).fill(password)
    const login = receive(page, 'POST', '/api/auth/login-json')
    await page.getByRole('button', { name: 'Log in', exact: true }).click()
    expect((await login).status()).toBe(200)
    await expect(page).not.toHaveURL(/\/user\/login$/)
    await page.goto('/chat')
    await page.getByText(label, { exact: true }).click()
    await expect(page).toHaveURL(/[?&]room=[0-9a-f-]{36}(?:&|$)/)
    const roomId = new URL(page.url()).searchParams.get('room')
    const messages = `${rooms}/${roomId}/messages`
    const composer = page.getByPlaceholder('Write a message…', { exact: true })
    const during = match => page.waitForResponse(async response => {
      if (new URL(response.url()).pathname !== messages || response.request().method() !== 'GET' || response.status() !== 200) return false
      return (await response.json().catch(() => null))?.items.some(match)
    })
    async function send(text, name) {
      const admission = receive(page, 'POST', messages)
      await composer.fill(text)
      await composer.press('Enter')
      const response = await admission
      const receipt = await response.json()
      await info.attach(name, { contentType: 'application/json', body: JSON.stringify({
        status: response.status(), ...(response.ok() ? {} : { detail: receipt.detail }),
      }) })
      expect(response.status(), `ordinary Chat admission for ${name}`).toBe(201)
      expect(receipt).toMatchObject({ room_id: roomId, text, direction: 'inbound', status: 'admitted' })
      return receipt
    }
    const rendered = (text, id) => page.locator(`.message-row[data-message-id="${id}"]`).getByText(text, { exact: true })
    await expect(composer).toBeEditable()
    const first = await send(question, 'standard-direct-admission')
    await expect.poll(async () => (await state()).responseCalls).toBe(1)
    const refresh = receive(page, 'POST', '/api/auth/refresh')
    const inputOnReload = during(item => item.id === first.id)
    await page.reload()
    const restored = await refresh
    expect(restored.status()).toBe(200)
    const { access_token } = await restored.json()
    const headers = { Authorization: `Bearer ${access_token}` }
    await inputOnReload
    await expect(rendered(question, first.id)).toBeVisible()
    expect((await state()).responseCalls).toBe(1)

    const firstResult = during(item => item.text === answer && item.reply_to === first.external_id)
    expect((await request.post(`${provider}/fixture/release`)).status()).toBe(204)
    const result = (await (await firstResult).json()).items.find(item => item.text === answer)
    await expect(rendered(answer, result.id)).toBeVisible()

    // Classification is independent of the assistant call: neither response
    // order is required, but the proposal must actually appear in the Chat.
    const approval = page.getByRole('region', { name: approvalTitle, exact: true })
    await expect(approval).toContainText(topicTitle)
    const currentHistory = await request.get(messages, { headers })
    expect(currentHistory.status()).toBe(200)
    const proposals = (await currentHistory.json()).items.filter(item => item.interaction?.title === approvalTitle)
    expect(proposals).toHaveLength(1)
    const proposed = proposals[0].interaction
    expect(proposed.status).toBe('PENDING')
    expect(proposed.options.map(option => option.id)).toEqual(['create', 'reject'])
    expect(await state()).toMatchObject({ responseCalls: 1, topicCalls: 1, decisionCalls: 0, voiceCalls: 0, unexpected: 0 })

    const path = `${rooms}/${roomId}/interactions/${proposed.id}`
    const rejection = receive(page, 'POST', `${path}/answer`)
    const reject = approval.getByRole('button', { name: 'Leave this activity unclassified', exact: true })
    await expect(reject).toBeEnabled()
    await reject.click()
    const rejected = await rejection
    expect(rejected.status()).toBe(200)
    expect(rejected.request().postDataJSON()).toEqual({ option_id: 'reject' })
    await expect.poll(async () => {
      const current = await request.get(path, { headers })
      expect(current.status()).toBe(200)
      return current.json()
    }).toMatchObject({ id: proposed.id, status: 'RESOLVED', selected_option_id: 'reject' })

    const readResult = during(item => item.text === readAnswer)
    const second = await send(readQuestion, 'standard-read-admission')
    const read = (await (await readResult).json()).items.find(item => item.text === readAnswer)
    expect(read).toMatchObject({ reply_to: second.external_id, direction: 'outbound' })
    await expect(rendered(readAnswer, read.id)).toBeVisible()
    const after = during(item => item.id === read.id)
    await page.reload()
    const { items } = await (await after).json()
    const transcript = items.filter(item => [question, answer, readQuestion, readAnswer].includes(item.text))
    expect(transcript.map(item => item.id)).toHaveLength(4)
    expect(transcript.map(item => item.id)).toEqual(expect.arrayContaining([first.id, result.id, second.id, read.id]))
    expect(items.filter(item => item.interaction?.title === approvalTitle)).toEqual([
      expect.objectContaining({ id: proposals[0].id,
        interaction: expect.objectContaining({ id: proposed.id, status: 'RESOLVED', selected_option_id: 'reject' }) }),
    ])
    await expect(rendered(readAnswer, read.id)).toBeVisible()
    expect(await state()).toEqual({ responseCalls: 3, decisionCalls: 0, topicCalls: 1, voiceCalls: 0, documentationReceipts: 1, unexpected: 0 })
    expect(paths.filter(path => path === '/api/__test' || path.startsWith('/api/__test/'))).toEqual([])
  } finally {
    await request.post(`${provider}/fixture/release`).catch(() => undefined)
    const observed = await state().catch(() => null)
    await info.attach('standard-provider-observations', { contentType: 'application/json', body: JSON.stringify(observed) })
  }
})
