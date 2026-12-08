import { usesNativeWork } from '@/core/api'

const workCommand = usesNativeWork ? 'work' : 'task'
const leftBoundary = String.raw`(?<![\p{L}\p{N}_])`
const rightBoundary = String.raw`(?=$|[^\p{L}\p{N}_])`
const workDirective = new RegExp(`${leftBoundary}@${workCommand}${rightBoundary}`, 'iu')
const visibleControls = new RegExp(
  String.raw`${leftBoundary}@(?:${workCommand}|eff(?:ort)?)${rightBoundary}(?:[ \t]+)?`, 'giu',
)

export function hasWorkDirective(value: string): boolean {
  return workDirective.test(value)
}

/** Keep Work controls in the posted message while hiding them from Chat projections. */
export function visibleMessageText(value: string): string {
  return value.replace(visibleControls, '').trim()
}
