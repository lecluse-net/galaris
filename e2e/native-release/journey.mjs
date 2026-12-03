export const email = 'first-install@example.com'
export const password = 'Cedar trail 38 Bright sea!'
export const label = 'First native release conversation'
export const rooms = '/api/chat/rooms'
export const textAgentCode = 'first-native-text-agent'
export const provider = 'http://127.0.0.1:19091'
export const model = 'deepseek/deepseek-v4.1-flash-1017'
export const requestId = 'resp-first-native-release-chat'
export const question = 'Which leaf did our fictional greenhouse record?'
export const answer = 'The fictional greenhouse recorded one silver leaf.'
export const readQuestion = 'Please read the official product documentation catalogue and confirm it is available.'
export const readAnswer = 'The installation has an indexed product documentation catalogue.'
export const topicTitle = 'Fictional greenhouse botany'
export const topicRequestId = 'synthetic-standard-topic-proposal'

export function receive(page, method, path) {
  return page.waitForResponse(response =>
    response.request().method() === method && new URL(response.url()).pathname === path,
  )
}
