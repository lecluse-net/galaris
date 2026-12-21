import { fixtureClient } from '../account.mjs'

async function snapshot(read) {
  const db = fixtureClient()
  await db.connect()
  try {
    await db.query('BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY')
    const scope = await db.query("SELECT 1 WHERE current_database()='rust_test' AND current_user='rust_test'")
    if (!scope.rowCount) throw new Error('Load metrics require disposable PostgreSQL')
    const result = await read(db)
    await db.query('COMMIT')
    return result
  } finally {
    await db.end()
  }
}

export async function deadlocks() {
  return snapshot(async db => {
    const result = await db.query('SELECT deadlocks::int FROM pg_stat_database WHERE datname=current_database()')
    return result.rows[0].deadlocks
  })
}

export async function counts(agentIds, roomIds) {
  return snapshot(async db => {
    const { rows } = await db.query(`
      WITH missions AS (
        SELECT id, status FROM work WHERE agent_id = ANY($1::integer[])
      )
      SELECT 'work_items' AS category, status::text AS state, count(*)::int AS total
        FROM missions GROUP BY status
      UNION ALL
      SELECT 'rounds', status, count(*)::int
        FROM conversation_rounds WHERE room_id = ANY($2::uuid[]) GROUP BY status
      UNION ALL
      SELECT 'notifications', notification_state, count(*)::int
        FROM conversation_work_links l JOIN missions w ON w.id=l.work_id
        GROUP BY notification_state`, [agentIds, roomIds])
    // Native Chat has no global conversation worker slot setting.
    const result = { work_items: {}, rounds: {}, notifications: {}, worker_slots: null }
    for (const { category, state, total } of rows) result[category][state] = total
    return result
  })
}

export async function timings(agentIds, roomIds, browserRoomIds, stopRoomIds) {
  return snapshot(async db => {
    const timings = { mission_queue: [], notification: [], browser_queue: [], browser_execution: [] }
    const attempts_ms = { dialogue: [], mission: [], stop: [] }
    // A Work can have distinct dispatch, planning and execution attempts.
    // Time delivery from the attempt acknowledged by the actual message.
    const missions = await db.query(`
      SELECT round(extract(epoch FROM first_attempt.started_at-w.created_at)*1000)::int AS queued,
             round(extract(epoch FROM m.created_at-terminal.finished_at)*1000)::int AS delivery
        FROM work w
        JOIN conversation_work_links l ON l.work_id=w.id
        LEFT JOIN work_attempts first_attempt ON first_attempt.work_id=w.id AND first_attempt.attempt_number=1
        LEFT JOIN work_attempts terminal ON terminal.work_id=w.id
             AND terminal.attempt_number=l.notification_work_attempt_count
        LEFT JOIN messenger_messages m ON m.id=l.notification_message_id
             AND l.notification_state='DELIVERED' AND m.direction='outbound' AND m.status='accepted'
        WHERE w.agent_id = ANY($1::integer[])`, [agentIds])
    for (const { queued, delivery } of missions.rows) {
      if (queued !== null) timings.mission_queue.push(queued)
      if (delivery !== null) timings.notification.push(delivery)
    }

    // Chat creates the round and its attempt together. Only the inference
    // worker's claim measures how long the browser turn actually waited.
    const rounds = await db.query(`
      SELECT CASE WHEN c.agent_id = ANY($1::integer[]) THEN 'mission'
                  WHEN r.room_id = ANY($4::uuid[]) THEN 'stop'
                  ELSE 'dialogue' END AS role,
             round(extract(epoch FROM a.finished_at-a.started_at)*1000)::int AS elapsed,
             round(extract(epoch FROM claim.started_at-r.created_at)*1000)::int AS queued,
             round(extract(epoch FROM r.finished_at-claim.started_at)*1000)::int AS execution
        FROM conversation_rounds r
        JOIN messenger_rooms room ON room.id=r.room_id
        JOIN connections c ON c.id=room.connection_id
        JOIN conversation_round_attempts a ON a.round_id=r.id
        LEFT JOIN LATERAL (
          SELECT min(i.started_at) AS started_at FROM llm_inference_attempts i
          WHERE i.inference_id=a.id AND a.attempt_number=1 AND r.room_id = ANY($3::uuid[])
        ) claim ON true
        WHERE r.room_id = ANY($2::uuid[])`, [agentIds, roomIds, browserRoomIds, stopRoomIds])
    for (const { role, elapsed, queued, execution } of rounds.rows) {
      if (elapsed !== null) attempts_ms[role].push(elapsed)
      if (queued !== null) timings.browser_queue.push(queued)
      if (execution !== null) timings.browser_execution.push(execution)
    }
    return { timings, attempts_ms }
  })
}
