import { incidentService } from './services/incidentService'

export default { key: 'incidents', run: incidentService.purge }
