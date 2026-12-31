export default { key: 'incidents', run: async () => (await import('./services/incidentService')).incidentService.purge() }
