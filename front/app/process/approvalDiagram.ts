import type { BpmnFlow, BpmnGraph, BpmnNode } from './services/nativeProcessService'

/** Layout only, without the editor's execution settings and event definitions. */
export interface ApprovalProcessGraph extends Pick<BpmnGraph, 'schema_version' | 'token_semantics'> {
  nodes: Array<Pick<BpmnNode, 'id' | 'kind' | 'title' | 'x' | 'y' | 'diagram_width' | 'default_flow'
    | 'start_event' | 'end_event' | 'event_subprocess' | 'is_for_compensation' | 'start_interrupting'
    | 'cancel_activity' | 'exclusive_gateway' | 'inclusive_gateway' | 'parallel_multiple' | 'instantiate'
    | 'parallel_event_gateway'> & {
      complex_gateway?: Pick<NonNullable<BpmnNode['complex_gateway']>, 'default_flow'>
      config: { case_when?: string[]; mode?: true }; body: ApprovalProcessGraph | null
    }>
  flows: Array<Omit<BpmnFlow, 'branch_wait' | 'called_start_event_id'>>
}
