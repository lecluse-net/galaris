export default { key: 'llm', run: async () => (await import('./services/llmCallService')).llmCallService.cleanup() }
