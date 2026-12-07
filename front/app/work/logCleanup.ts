import { workService } from './services/workService'

export default { key: 'work_items', run: () => workService.cleanup() }
