import { addDays, zonedInstant } from './calendarDates'
import type { CalendarDraft } from './services/calendarService'

interface Field { name: string; value: string; zone?: string }

// Read only the fields of the new-event form. Nested alarms have their own descriptions.
function eventFields(content: string): Field[][] {
  const events: Field[][] = []
  const stack: string[] = []
  for (const line of content.replace(/^\uFEFF/, '').replace(/\r?\n[ \t]/g, '').split(/\r\n?|\n/)) {
    if (!line) continue
    let quoted = false, colon = 0
    for (; colon < line.length; colon++) {
      if (line[colon] === '"') quoted = !quoted
      if (!quoted && line[colon] === ':') break
    }
    const header = line.slice(0, colon)
    const name = header.split(';', 1)[0]!.toUpperCase()
    const value = line.slice(colon + 1)
    if (name === 'BEGIN') {
      stack.push(value.toUpperCase())
      if (stack.at(-1) === 'VEVENT') events.push([])
    } else if (name === 'END') {
      if (stack.pop() !== value.toUpperCase()) throw new Error('Unbalanced iCalendar component')
    } else if (stack.at(-1) === 'VEVENT') {
      const zone = /;TZID=(?:"([^"]+)"|([^;]+))/i.exec(header)
      events.at(-1)!.push({ name, value, zone: zone?.[1] ?? zone?.[2] })
    }
  }
  if (stack.length || !events.length) throw new Error('Expected a complete calendar event')
  return events
}

function dateValue(value: string, zone: string): string {
  const match = /^(\d{4})(\d\d)(\d\d)(?:T(\d\d)(\d\d)(\d\d)?(Z)?)?$/i.exec(value)
  if (!match) throw new Error('Invalid calendar date')
  const [, year, month, day, hour, minute, second, utc] = match
  const date = [year, month, day].join('-')
  if (addDays(date, 0) !== date) throw new Error('Invalid calendar day')
  if (!hour) return date
  const instant = zonedInstant(date + 'T' + hour + ':' + minute, utc ? 'UTC' : zone)
  return new Date(Date.parse(instant) + Number(second ?? 0) * 1000).toISOString()
}

function durationSeconds(value: string): number {
  const match = /^P(?:(\d+)W|(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?)$/i.exec(value)
  if (!match) throw new Error('Invalid calendar duration')
  const [, weeks, days, hours, minutes, seconds] = match
  return (Number(weeks ?? 0) * 7 + Number(days ?? 0)) * 86400 +
    Number(hours ?? 0) * 3600 + Number(minutes ?? 0) * 60 + Number(seconds ?? 0)
}

// Multi-event calendars need the existing whole-file import, not a partial draft.
export function icsDraft(content: string, defaultZone: string): CalendarDraft | null {
  const events = eventFields(content)
  if (events.length !== 1) return null
  const fields = events[0]!
  const get = (name: string) => fields.find(field => field.name === name)
  const text = (name: string) => (get(name)?.value ?? '').replace(/\\([nN,;\\])/g, (_, c: string) => /n/i.test(c) ? '\n' : c)
  const first = get('DTSTART'), last = get('DTEND')
  if (!first) throw new Error('Missing calendar start')
  const timezone = first.zone || defaultZone
  const start = dateValue(first.value, timezone)
  const allDay = start.length === 10
  const duration = get('DURATION')
  const seconds = !last && duration ? durationSeconds(duration.value) : allDay ? 86400 : 3600
  const end = last ? dateValue(last.value, last.zone || timezone)
    : allDay ? addDays(start, seconds / 86400) : new Date(Date.parse(start) + seconds * 1000).toISOString()
  if (allDay !== (end.length === 10)) throw new Error('Inconsistent event dates')
  const dates = (name: string) => fields.filter(field => field.name === name)
    .flatMap(field => field.value.split(',').map(value => dateValue(value, field.zone || timezone)))
  return {
    uid: text('UID'), summary: text('SUMMARY'), description: text('DESCRIPTION'), location: text('LOCATION'),
    timezone, start, end, all_day: allDay, start_date: allDay ? start : null, end_date: allDay ? end : null,
    rrule: get('RRULE')?.value ?? null, rdates: dates('RDATE'), exdates: dates('EXDATE'),
  }
}
