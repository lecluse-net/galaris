import assert from "node:assert/strict";
import test from "node:test";
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { RenderQueue, SessionPool } from "./sessions.mjs";

function gate() {
  let resolve;
  const promise = new Promise((r) => { resolve = r; });
  return { promise, resolve };
}
function session(id = "one") {
  return { id, touchedAt: 0, idleTtlMs: 500, context: { close: async () => {} } };
}

test("queued renders defer reading, skip disconnects and reuse slots after failure", async () => {
  const queue = new RenderQueue();
  const ready = gate();
  const reads = [];
  const first = queue.run(new EventEmitter(), () => ready.promise);
  const second = queue.run(new EventEmitter(), () => ready.promise);
  const client = new EventEmitter();
  const cancelled = queue.run(client, () => reads.push("cancelled"));
  const third = queue.run(new EventEmitter(), () => { reads.push("third"); throw Error("invalid JSON"); });
  const fourth = queue.run(new EventEmitter(), () => reads.push("fourth"));
  client.emit("close");
  await cancelled;
  assert.deepEqual(reads, []);
  assert.equal(queue.busy, true);
  ready.resolve();
  await Promise.all([first, second, assert.rejects(third, /invalid JSON/), fourth]);
  assert.deepEqual(reads, ["third", "fourth"]);
  assert.equal(queue.busy, false);
});

test("incomplete uploads yield to a ready render and preserve split UTF-8", async () => {
  const queue = new RenderQueue();
  const source = Buffer.from("a📄b");
  const uploads = [new PassThrough(), new PassThrough()];
  const completed = [];
  const pending = uploads.map(request => {
    request.write(source.subarray(0, 3));
    return queue.receive(request, new EventEmitter(), text => completed.push(text));
  });
  await new Promise(resolve => setImmediate(resolve));
  const next = new PassThrough();
  next.complete = true;
  next.end("ready");
  await queue.receive(next, new EventEmitter(), text => completed.push(text));
  assert.deepEqual(completed, ["ready"]);
  for (const request of uploads) {
    request.complete = true;
    request.end(source.subarray(3));
  }
  await Promise.all(pending);
  assert.deepEqual(completed, ["ready", "a📄b", "a📄b"]);
  assert.equal(queue.busy, false);
});

test("pending creations reserve capacity and release it on failure", async () => {
  const pool = new SessionPool(1);
  const ready = gate();
  const first = pool.create(async () => { await ready.promise; throw Error("creation failed"); }, () => {});
  await assert.rejects(pool.create(() => session(), () => {}), { code: "capacity_reached" });
  ready.resolve();
  await assert.rejects(first, /creation failed/);
  assert.equal(await pool.create(() => session(), () => "ready"), "ready");
});

test("failed initialization closes context and returns capacity", async () => {
  const pool = new SessionPool(1);
  let closed = 0;
  const item = session();
  item.context.close = async () => { closed += 1; };
  await assert.rejects(pool.create(() => item, () => { throw Error("navigation failed"); }), /navigation failed/);
  assert.equal(closed, 1);
  assert.equal(pool.size, 0);
  await pool.create(() => session(), () => {});
});

test("admission uses current capacity without evicting sessions and expiry uses each session's idle timeout", async () => {
  const pool = new SessionPool(1);
  const first = session("one");
  const second = { ...session("two"), idleTtlMs: 10_000 };
  await pool.create(() => first, () => {}, 1);
  await pool.create(() => second, () => {}, 2);
  await assert.rejects(pool.create(() => session("three"), () => {}, 1), { code: "capacity_reached" });
  assert.equal(pool.size, 2);
  await pool.sweep(Date.now() + 1_000);
  assert.equal(pool.has(first.id), false);
  assert.equal(pool.has(second.id), true);
  second.idleTtlMs = 500;
  await pool.sweep(Date.now() + 1_000);
  assert.equal(pool.size, 0);
});

test("actions serialize, failures release queue, expiry never closes busy sessions", async () => {
  const pool = new SessionPool(1);
  const item = session();
  await pool.create(() => item, () => {});
  const ready = gate();
  const calls = [];
  const first = pool.run(item, async () => { calls.push("first"); await ready.promise; throw Error("failed"); });
  const second = pool.run(item, async () => { calls.push("second"); });
  await pool.sweep(Date.now() + 1000);
  assert.equal(pool.size, 1);
  assert.deepEqual(calls, ["first"]);
  ready.resolve();
  await assert.rejects(first, /failed/);
  await second;
  assert.deepEqual(calls, ["first", "second"]);
  await pool.sweep(Date.now() + 1000);
  assert.equal(pool.size, 0);
});

test("close waits for accepted actions, rejects new actions and holds capacity until cleanup", async () => {
  const pool = new SessionPool(1);
  const item = session();
  const action = gate();
  const cleanup = gate();
  item.context.close = () => cleanup.promise;
  await pool.create(() => item, () => {});
  const running = pool.run(item, () => action.promise);
  const closed = pool.close(item.id);
  await assert.rejects(pool.run(item, () => {}), { code: "session_not_found" });
  await assert.rejects(pool.create(() => session("two"), () => {}), { code: "capacity_reached" });
  action.resolve();
  await running;
  assert.equal(pool.size, 1);
  cleanup.resolve();
  await closed;
  await pool.create(() => session("two"), () => {});
});
