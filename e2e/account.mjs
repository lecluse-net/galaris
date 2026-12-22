import { randomUUID } from 'node:crypto'
import { setTimeout as delay } from 'node:timers/promises'
import { Client } from 'pg'

// Only the disposable browser network has this PostgreSQL service. The real
// application performs login, authorization and all actions under test.
export function fixtureClient() {
  return new Client({
    host: 'postgres', port: 5432, database: 'rust_test', user: 'rust_test',
    password: 'synthetic@rust:test/only', connectionTimeoutMillis: 5000,
  })
}

export async function seedTopicUsage(account, topicId) {
  const db = fixtureClient()
  await db.connect()
  try {
    const result = await db.query(`WITH fixture AS (
        SELECT r.id AS room_id, c.agent_id FROM messenger_rooms r
        JOIN connections c ON c.id=r.connection_id
        WHERE r.id=$1 AND c.agent_id=$2 AND current_database()='rust_test' AND current_user='rust_test'
      ), job AS (
        INSERT INTO work(id,label,status,ai,cost,topic_id,agent_id)
        SELECT gen_random_uuid(),'Synthetic monthly accounting','SUCCESS',true,0,$3,agent_id FROM fixture RETURNING id
      ), turn AS (
        INSERT INTO conversation_rounds(id,room_id,topic_id,status)
        SELECT gen_random_uuid(),room_id,$3,'SUCCEEDED' FROM fixture RETURNING id
      )
      INSERT INTO llm_calls(id,work_id,conversation_round_id,provider_name,requested_model,effective_model,
        status,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
        input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,
        cost,inference_cost,started_at,duration,created_at,updated_at)
      SELECT gen_random_uuid(),CASE WHEN is_work THEN job.id END,CASE WHEN NOT is_work THEN turn.id END,
        'synthetic','model','model','finished',false,'[]','','','','','[]','{}',1,1,2,0,0,0,
        99,amount,started,1,now(),now()
      FROM job CROSS JOIN turn CROSS JOIN (VALUES
        (true,0.125,'2026-07-15T12:00:00Z'::timestamptz),
        (false,0.25,'2026-07-16T12:00:00Z'::timestamptz),
        (true,0.5,'2026-08-15T12:00:00Z'::timestamptz)
      ) AS calls(is_work,amount,started)`, [account.rooms[0], account.agent_id, topicId])
    if (result.rowCount !== 3) throw new Error('Expected three synthetic calls for the fixture room')
  } finally {
    await db.end()
  }
}

export async function seedAccount({ memoryGraph = false, calendar = false, calendarOnly = false } = {}) {
  const db = fixtureClient()
  const suffix = randomUUID().slice(-12)
  const email = `e2e-${suffix}@example.com`
  const password = randomUUID()
  const rooms = [randomUUID(), randomUUID()]
  await db.connect()
  try {
    await db.query('BEGIN')
    const one = async (sql, params = []) => {
      const { rows } = await db.query(sql, params)
      if (rows.length !== 1) throw new Error('Expected one disposable browser fixture record')
      return rows[0]
    }
    await one(`SELECT 1 FROM llm_profiles WHERE code='synthetic-survey'
               AND current_database()='rust_test' AND current_user='rust_test'`)
    const user = await one(`INSERT INTO users(email,display_name,hashed_password,is_active,language)
        VALUES ($1,'Browser Tester',crypt($2,gen_salt('bf',4)),true,'fr') RETURNING id`, [email, password])
    if (calendarOnly) {
      const role = await one('INSERT INTO roles(code) VALUES($1) RETURNING id', [`calendar-${suffix}`])
      await one(`INSERT INTO role_privileges(role_id,privilege_id)
          SELECT $1,id FROM privileges WHERE code='CALENDAR_EDIT' RETURNING privilege_id`, [role.id])
      await one('INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true) RETURNING role_id', [user.id, role.id])
      await db.query('COMMIT')
      return { email, password }
    }
    await one(`INSERT INTO assignments(user_id,role_id,is_default)
        SELECT $1,id,true FROM roles WHERE code='admin' RETURNING role_id`, [user.id])
    const title = await one("INSERT INTO titles(label,gender) VALUES ($1,'M') RETURNING id", [`Browser ${suffix}`])
    const agent = await one(`INSERT INTO agents(user_id,title_id,code,first_name,last_name,agent_driver,profile_id)
        SELECT $1,$2,$3,'Browser',$4,'internal',id FROM llm_profiles WHERE code='synthetic-survey'
        RETURNING id`, [user.id, title.id, `browser-${suffix}`, suffix])
    const chat = await one(`INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id,service_id`, [agent.id])
    await db.query(`INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code IN ('process','document','file_sharing','project')`, [agent.id])
    if (calendar) {
      await one(`INSERT INTO connections(service_id,agent_id,active,singleton_key)
          SELECT id,$1,true,0 FROM services WHERE code='calendar' RETURNING id`, [agent.id])
    }
    const human = await one(`INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name,is_ai)
        VALUES (gen_random_uuid(),$1,$2,$3,'Browser Tester',false) RETURNING id`, [chat.service_id, user.id, `user:${user.id}`])
    const assistant = await one(`INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai)
        VALUES (gen_random_uuid(),$1,$2,$3,$4,true) RETURNING id`, [chat.service_id, agent.id, `agent:${agent.id}`, `Browser ${suffix}`])
    for (const room of rooms) {
      await db.query(`INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
          VALUES ($1,$2,$3,$4,'direct','text')`, [room, chat.id, room, room === rooms[0] ? `Browser ${suffix}` : `Other room ${suffix}`])
      await db.query(`INSERT INTO messenger_room_users(room_id,user_id,role)
          VALUES ($1,$2,'owner'),($1,$3,'member')`, [room, human.id, assistant.id])
    }
    if (memoryGraph) {
      // Two directed rings give every node four neighbors without collapsible leaves.
      await db.query(`WITH keys AS MATERIALIZED (
          SELECT i, gen_random_uuid() AS id FROM generate_series(0,2999) i
        ), items AS (
          INSERT INTO memory_items(id,owner_agent_id,resource_id,title,content_hash)
          SELECT id,$1,id::text,'Synthetic node '||i,repeat('0',64) FROM keys RETURNING id
        )
        INSERT INTO memory_links(id,source_item_id,target_item_id,relation_type)
        SELECT gen_random_uuid(),a.id,b.id,'related_to'
        FROM keys a JOIN items ON items.id=a.id CROSS JOIN (VALUES (1),(37)) offsets(step)
        JOIN keys b ON b.i=(a.i+offsets.step)%3000`, [agent.id])
    }
    await db.query('COMMIT')
    return { email, password, agent_id: agent.id, agent_label: `Browser ${suffix}`, rooms }
  } finally {
    // Closing also rolls back a failed seed.
    await db.end()
  }
}

export async function loginAccount(request, fixture) {
  return loginWithRetry(() => request.post('/api/auth/login-json', {
    data: { email: fixture.email, password: fixture.password },
  }))
}

export async function loginViaPage(page, fixture) {
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/auth/refresh'))
  await page.goto('/user/login')
  await refresh
  const login = await loginWithRetry(async () => {
    await page.locator('input[type=email]').fill(fixture.email)
    await page.locator('input[type=password]').fill(fixture.password)
    const submitted = page.waitForResponse(response => response.url().endsWith('/api/auth/login-json'))
    await page.locator('button[type=submit]').click()
    return submitted
  })
  if (login.status() !== 200) throw new Error(`Login failed with HTTP ${login.status()}`)
  return login
}

// UI and API logins share a single browser IP. Respect the server window once.
export async function loginWithRetry(login) {
  let response = await login()
  if (response.status() === 429) {
    const seconds = Number(response.headers()['retry-after'])
    if (!Number.isInteger(seconds) || seconds < 1 || seconds > 60) throw new Error('Invalid login retry window')
    await response.dispose?.()
    await delay((seconds + 1) * 1000)
    response = await login()
  }
  return response
}
