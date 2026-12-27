import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { renderContext } from './render-context.mjs';
import { RenderQueue } from './sessions.mjs';

test('a stalled renderer releases its slot even when closing Chromium stalls', async () => {
  const queue = new RenderQueue();
  const client = new EventEmitter();
  const stalled = new Promise(() => {});
  let closed = 0;
  const browser = { newContext: async () => ({ close() { closed++; return stalled; } }) };
  const result = queue.run(client, () => renderContext(browser, {}, client, () => stalled, 0.02));
  await assert.rejects(result, { code: 'render_timeout', status: 504 });
  assert.equal(closed, 1);
  assert.equal(client.listenerCount('close'), 0);
  assert.equal(queue.busy, false);
  assert.equal(await queue.run(client, () => 'next'), 'next');
});

test('disconnect cancels unlimited rendering and disposes a late context once', async () => {
  const client = new EventEmitter();
  let resolve;
  let closed = 0;
  const browser = { newContext: () => new Promise(done => { resolve = done; }) };
  const result = renderContext(browser, {}, client, () => assert.fail('started after disconnect'), 0);
  client.emit('close');
  await assert.rejects(result, { code: 'render_cancelled' });
  resolve({ close: async () => { closed++; } });
  await new Promise(done => setImmediate(done));
  assert.equal(closed, 1);
});
