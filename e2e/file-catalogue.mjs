import { createHash, randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { expect } from '@playwright/test'
import { fixtureClient } from './account.mjs'

const digest = value => createHash('sha256').update(value).digest('hex')

// This peer lives in the isolated Playwright container on agent-ui's network.
export async function fileProvider({ page }, use) {
  const png = Buffer.from(await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 160
    canvas.height = 100
    const context = canvas.getContext('2d')
    context.fillStyle = 'turquoise'
    context.fillRect(0, 0, canvas.width, canvas.height)
    return canvas.toDataURL().split(',')[1]
  }), 'base64')
  let version = 'v1'
  const server = createServer((request, response) => {
    const directory = /\/(first|second)\/?$/.test(request.url)
    if (!directory && (!version || !/\/(first\/synthetic|second\/synthetic-copy)\.png$/.test(request.url))) {
      response.writeHead(404).end()
    } else if (!directory && request.method === 'DELETE') {
      if (request.headers['if-match'] !== version) return response.writeHead(412).end()
      version = null
      response.writeHead(204).end()
    } else if (!directory && request.method === 'GET') {
      response.writeHead(200, { 'Content-Type': 'image/png', 'Content-Length': png.length, etag: version }).end(png)
    } else if (request.method === 'PROPFIND') {
      const entry = (path, folder) => `<d:response><d:href>${path}</d:href><d:propstat><d:prop>
        ${folder ? '<d:resourcetype><d:collection/></d:resourcetype>' : `<d:resourcetype/>
        <d:getetag>${version}</d:getetag><d:getcontentlength>${png.length}</d:getcontentlength>
        <d:getcontenttype>image/png</d:getcontenttype>`}
        </d:prop><d:status>HTTP/1.1 200 OK</d:status>
        </d:propstat></d:response>`
      const child = directory && version && request.headers.depth === '1'
        ? entry(request.url.replace(/\/$/, '') + (request.url.includes('/first') ? '/synthetic.png' : '/synthetic-copy.png'), false) : ''
      response.writeHead(207, { 'Content-Type': 'application/xml' })
        .end(`<d:multistatus xmlns:d="DAV:">${entry(request.url, directory)}${child}</d:multistatus>`)
    } else response.writeHead(405).end()
  })
  server.listen(0, '0.0.0.0')
  await once(server, 'listening')
  try {
    await use({ png, url: `http://agent-ui:${server.address().port}/cloud`, change(etag) { version = etag } })
  } finally {
    server.close()
    server.closeAllConnections()
  }
}

// Start at the historical state under test, one indexed file with two locations.
export async function seedFileCatalogue(request, headers, agent, { png, url }, { empty = false } = {}) {
  const db = fixtureClient()
  await db.connect()
  const code = `dav-${agent}`
  const file = randomUUID()
  const primaryEntry = randomUUID()
  const uris = [`${code}://first/synthetic.png`, `${code}://second/synthetic-copy.png`]
  try {
    const { rows: [connection] } = await db.query(`WITH service AS (
      INSERT INTO services(code,label,description,connection_schema,file_share_config)
      VALUES($1,'Synthetic WebDAV','','{"params":{"login":{"type":"string"},"password":{"type":"password"}}}',$2)
      RETURNING id)
      INSERT INTO connections(service_id,agent_id,active) SELECT id,$3,true FROM service RETURNING id`,
    [code, { service: 'nextcloud', base_url: url, param_map: { login: 'login', password: 'password' } }, agent])
    const saved = await request.post(`/api/connections/${connection.id}/params/bulk`, {
      headers, data: { connection_id: connection.id, params: { login: 'fixture', password: 'synthetic' } },
    })
    expect(saved.ok(), await saved.text()).toBeTruthy()
    if (empty) {
      await db.query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'services.fileindexing','recursive')", [connection.id])
      return { root: `${code}://first/`, uri: uris[0] }
    }
    await db.query('BEGIN')
    const hash = digest(png)
    const fingerprint = digest(`{"checksum": null, "etag": "v1", "is_collection": false, "media_type": "image/png", "modified_at": null, "revision": null, "size": ${png.length}}`)
    await db.query(`INSERT INTO memory_items(id,owner_agent_id,resource_id,title,node_kind,content,content_hash,
        source_managed,managed_source_kind,managed_source_ref,deletion_protected,primary_url,file_sha256,file_media_type,file_size_bytes)
      VALUES($1,$2,gen_random_uuid()::text,'synthetic.png','file','',encode(sha256(''::bytea),'hex'),true,'file_catalogue',$6,
        true,$3,$4,'image/png',$5)`, [file, agent, uris[0], hash, png.length, primaryEntry])
    const directories = []
    for (const uri of uris) {
      const folder = uri.slice(0, uri.lastIndexOf('/') + 1)
      const directoryEntry = randomUUID()
      const { rows: [parent] } = await db.query(`WITH directory AS (
        INSERT INTO memory_items(id,owner_agent_id,resource_id,title,node_kind,content,content_hash,
          source_managed,managed_source_kind,managed_source_ref,deletion_protected,primary_url)
        VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,$2,'directory','',encode(sha256(''::bytea),'hex'),true,
          'file_catalogue',$5,true,$3) RETURNING id
      ) INSERT INTO memory_links(id,source_item_id,target_item_id,relation_type)
        SELECT gen_random_uuid(),id,$4,'parent_of' FROM directory RETURNING source_item_id`,
      [agent, folder.split('/').at(-2), folder, file, directoryEntry])
      directories.push(parent.source_item_id)
      await location(parent.source_item_id, directoryEntry, { name: folder.split('/').at(-2), uri: folder, is_collection: true })
      await location(file, uri === uris[0] ? primaryEntry : randomUUID(), {
        name: uri.split('/').at(-1), uri, media_type: 'image/png', size: png.length, is_collection: false, etag: 'v1',
      })
    }
    async function location(node, entry, descriptor) {
      const { uri, is_collection: folder } = descriptor
      await db.query(`WITH location AS (
        INSERT INTO memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2) RETURNING id,url
      ) INSERT INTO file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,uri_key,generation,
        descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,memory_url_id,file_sha256,fingerprint_version,source_version)
        SELECT $8,c.agent_id,c.id,encode(sha256(convert_to(jsonb_build_array(
          s.file_share_config,s.global_params,s.connection_schema,s.mcp_config,
          (SELECT jsonb_object_agg(param_name,param_value) FROM connection_params WHERE connection_id=c.id)
        )::text,'UTF8')),'hex'),'internal',l.url,$3,1,$4,'','',true,now(),now(),l.id,$5,$6,$6
        FROM location l CROSS JOIN connections c JOIN services s ON s.id=c.service_id WHERE c.id=$7`,
      [node, uri, digest(uri), descriptor, folder ? null : hash, folder ? null : fingerprint, connection.id, entry])
    }
    await db.query('COMMIT')
    return { file_uris: uris, file_item_id: file, directories }
  } finally {
    await db.end()
  }
}
