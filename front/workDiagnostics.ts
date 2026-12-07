import { defineAsyncView } from '@/core/util/facade'
import { hasAnyPrivilege, labSectionPrivileges } from '@/app/lab/interface'
import type { WorkDiagnosticsContribution } from '@/app/work/contracts'

export default {
  component: defineAsyncView(async () => (await import('@/app/lab')).WorkLabCaptureMenu),
  canUse: hasPrivilege => hasAnyPrivilege(hasPrivilege, [
    labSectionPrivileges.dispatcher[1], labSectionPrivileges.planner[1], labSectionPrivileges.work_executor[1],
  ]),
} satisfies WorkDiagnosticsContribution
