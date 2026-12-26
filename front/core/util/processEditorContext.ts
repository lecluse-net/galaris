/** Process editor snapshot attached to a single Chat message. */
export interface ProcessEditorContext {
  code: string | null
  revision: number | null
  title: string
  description: string
  scope_path: readonly string[]
  selected_node_id: string | null
  selected_node_title: string | null
  selected_node_kind: string | null
  selected_flow_id: string | null
  diagram_format: 'graph' | 'scope_summary' | 'bpmn_xml' | 'omitted'
  diagram: string
}

export const processEditorDiagramLimit = 24_000
