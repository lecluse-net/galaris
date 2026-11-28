/** Connect the Process editor to reusable cases owned by the Lab. */
import { labSectionPrivileges } from '@/app/lab/interface'

export { processCampaignService, type EditorSimulationCase, type LinkedProcessTest, type SimulationEvent } from '@/app/lab/interface'
export const [processSimulationReadPrivilege, processSimulationEditPrivilege] = labSectionPrivileges.processes
