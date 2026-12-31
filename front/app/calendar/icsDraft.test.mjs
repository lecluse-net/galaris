import { test } from 'node:test'
import assert from 'node:assert/strict'
import { loadTypescript } from '../../test-support/load-typescript.mjs'

const clock = loadTypescript(new URL('../../core/util/timezone.ts', import.meta.url), {})
const dates = loadTypescript(new URL('./calendarDates.ts', import.meta.url), { '@/core/util': clock })
const { icsDraft } = loadTypescript(new URL('./icsDraft.ts', import.meta.url), { './calendarDates': dates })

function draft(...lines) {
  return icsDraft(['BEGIN:VCALENDAR', 'BEGIN:VEVENT', ...lines, 'END:VEVENT', 'END:VCALENDAR'].join('\r\n'), 'Europe/Paris')
}

test('ICS drafts unfold event text, keep the UTC instant and exclude alarm descriptions', () => {
  const item = draft('SUMMARY:Meeting\\, team', 'DESCRIPTION:Some long', '  text\\nLine two',
    'DTSTART:20261112T123015Z', 'DURATION:PT1H30M', 'BEGIN:VALARM', 'DESCRIPTION:Alarm only', 'END:VALARM')
  assert.equal(item.summary, 'Meeting, team')
  assert.equal(item.description, 'Some long text\nLine two')
  assert.equal(item.start, '2026-11-12T12:30:15.000Z')
  assert.equal(item.end, '2026-11-12T14:00:15.000Z')
})

test('ICS drafts preserve exclusive all-day ends, recurrence and exceptions', () => {
  const item = draft('DTSTART;VALUE=DATE:20261112', 'DTEND;VALUE=DATE:20261115', 'RRULE:FREQ=WEEKLY', 'EXDATE;VALUE=DATE:20261119,20261126')
  assert.equal(item.all_day, true)
  assert.equal(item.start_date, '2026-11-12')
  assert.equal(item.end_date, '2026-11-15')
  assert.equal(item.rrule, 'FREQ=WEEKLY')
  assert.deepEqual([...item.exdates], ['2026-11-19', '2026-11-26'])
  assert.equal(draft('DTSTART;VALUE=DATE:20261231').end_date, '2027-01-01')
})

test('ICS drafts resolve floating times in the calendar timezone and report invalid documents', () => {
  assert.equal(draft('DTSTART:20260704T133000').start, '2026-07-04T11:30:00.000Z')
  assert.throws(() => draft('SUMMARY:Missing date'))
  assert.throws(() => draft('DTSTART:20260230'))
  assert.throws(() => icsDraft('invalid', 'UTC'))
})
