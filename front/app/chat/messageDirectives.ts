const VISIBLE_WORK_CONTROL_DIRECTIVE_RE = /(?<![\p{L}\p{N}_])@(?:work|eff(?:ort)?)(?=$|[^\p{L}\p{N}_])(?:[ \t]+)?/giu

/** Keep Work controls in the posted message while hiding them from Chat projections. */
export function visibleMessageText(value: string): string {
  return value.replace(VISIBLE_WORK_CONTROL_DIRECTIVE_RE, '').trim()
}
