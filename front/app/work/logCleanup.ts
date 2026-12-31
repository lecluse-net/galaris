export default { key: 'work_items', run: async () => (await import('./services/workService')).workService.cleanup() }
