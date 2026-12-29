import test from "node:test";
import assert from "node:assert/strict";
import { BdsRealtimePlayer } from "../src/realtime-player.js";

test("realtime playback cannot bypass the two-second prebuffer", () => {
  const messages = [];
  const statuses = [];
  const player = new BdsRealtimePlayer({ onStatus: (message) => statuses.push(message) });
  player.active = true;
  player.loading = true;
  player.playRequested = true;
  player.info = { sampleRate: 48_000, frameCount: 300_000 };
  player.node = { port: { postMessage: (message) => messages.push(message) } };

  player.queuedFrames = 48_000 * 1.99;
  player._maybeStart();
  assert.equal(player.playing, false);
  assert.equal(player.loading, true);
  assert.equal(messages.length, 0);

  player.queuedFrames = 48_000 * 2;
  player._maybeStart();
  assert.equal(player.playing, true);
  assert.equal(player.loading, false);
  assert.equal(player.playRequested, false);
  assert.deepEqual(messages, [{ type: "play" }]);
  assert.equal(statuses.at(-1), "Playing BDS1 · CRC32 check running in background · adaptive buffer active.");
});

test("payload blocks are prefetched concurrently but transferred to the stateful decoder in file order", async () => {
  const player = new BdsRealtimePlayer();
  const pendingReads = [];
  const posted = [];
  player.active = true;
  player.generation = 7;
  player.info = {
    sampleRate: 48_000,
    osr: 64,
    payloadOffset: 100,
    payloadSize: 4 * 512 * 1024,
  };
  player.file = {
    slice(start, end) {
      return {
        arrayBuffer: () => new Promise((resolve) => {
          pendingReads.push({ start, end, resolve });
        }),
      };
    },
  };
  player.worker = {
    postMessage(message, transfer) {
      posted.push({ message, transfer });
    },
  };

  player._requestMore();
  assert.equal(pendingReads.length, 4, "four reads should be issued without waiting for the first read");
  assert.equal(player.inFlightChunks, 4);
  assert.equal(player.readBatchPending, true);

  for (const read of [...pendingReads].reverse()) {
    const size = read.end - read.start;
    read.resolve(new Uint8Array(size).buffer);
  }
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(posted.length, 4);
  assert.deepEqual(posted.map((item) => item.message.offset), [
    0, 512 * 1024, 1024 * 1024, 1536 * 1024,
  ]);
  assert.ok(posted.every((item) => item.message.bytes instanceof Uint8Array));
  assert.equal(player.readBatchPending, false);
});


test("stale worker messages from an older generation are ignored", () => {
  const statuses = [];
  const player = new BdsRealtimePlayer({ onStatus: (message) => statuses.push(message) });
  player.active = true;
  player.generation = 9;
  player._handleWorkerMessage({
    type: "error", generation: 8, message: "stale failure",
  });
  assert.equal(player.active, true);
  assert.equal(statuses.length, 0);
});

test("stop terminates worker, disconnects output, closes context, and resets counters", async () => {
  const player = new BdsRealtimePlayer();
  const events = [];
  player.active = true;
  player.loading = true;
  player.playing = true;
  player.queuedFrames = 1234;
  player.inFlightChunks = 2;
  player.worker = {
    postMessage(message) { events.push(message.type); },
    terminate() { events.push("terminate"); },
  };
  player.node = {
    port: { postMessage(message) { events.push(message.type); } },
    disconnect() { events.push("node-disconnect"); },
  };
  player.gain = { disconnect() { events.push("gain-disconnect"); } };
  player.context = { async close() { events.push("context-close"); } };
  await player.stop("Stopped for test.");
  assert.deepEqual(events, [
    "cancel", "terminate", "stop", "node-disconnect", "gain-disconnect", "context-close",
  ]);
  assert.equal(player.active, false);
  assert.equal(player.loading, false);
  assert.equal(player.playing, false);
  assert.equal(player.queuedFrames, 0);
  assert.equal(player.inFlightChunks, 0);
  assert.equal(player.worker, null);
  assert.equal(player.context, null);
});


test("prefetch backpressure keeps queued plus in-flight audio within the ten-second target", () => {
  const player = new BdsRealtimePlayer();
  let readCalls = 0;
  player.active = true;
  player.info = {
    sampleRate: 48_000,
    osr: 64,
    payloadOffset: 100,
    payloadSize: 8 * 1024 * 1024,
  };
  player.file = {
    slice() {
      readCalls += 1;
      return { arrayBuffer: async () => new ArrayBuffer(1) };
    },
  };
  player.worker = { postMessage() {} };

  player.queuedFrames = 48_000 * 9;
  player.inFlightFrames = 48_000;
  player._requestMore();
  assert.equal(readCalls, 0);
  assert.equal(player.nextPayloadOffset, 0);

  player.inFlightFrames = 0;
  player.queuedFrames = 48_000 * 10;
  player._requestMore();
  assert.equal(readCalls, 0);
  assert.equal(player.nextPayloadOffset, 0);
});


test("long-file prefetch simulation stays bounded and preserves every payload offset", async () => {
  const player = new BdsRealtimePlayer();
  const chunkBytes = 512 * 1024;
  const totalChunks = 32;
  const payloadSize = chunkBytes * totalChunks;
  const pendingReads = [];
  const transferredOffsets = [];
  let peakOutstanding = 0;
  let peakOutstandingBytes = 0;
  let outstandingBytes = 0;
  let outstandingReads = 0;

  player.active = true;
  player.generation = 41;
  player.info = {
    sampleRate: 48_000,
    osr: 64,
    payloadOffset: 44 + 128,
    payloadSize,
  };
  player.file = {
    slice(start, end) {
      const count = end - start;
      return {
        arrayBuffer: () => new Promise((resolve) => {
          pendingReads.push({ start, end, count, resolve: (buffer) => {
            outstandingBytes -= count;
            outstandingReads -= 1;
            resolve(buffer);
          } });
          outstandingBytes += count;
          outstandingReads += 1;
          peakOutstanding = Math.max(peakOutstanding, outstandingReads);
          peakOutstandingBytes = Math.max(peakOutstandingBytes, outstandingBytes);
        }),
      };
    },
  };
  player.worker = {
    postMessage(message) {
      if (message.type === "play-decode") transferredOffsets.push(message.offset);
    },
  };

  // Prevent the player’s automatic refill callback from racing this deterministic
  // batch-by-batch simulation. Each next batch is requested explicitly below.
  const requestMore = player._requestMore.bind(player);
  let allowScheduledPrefetch = false;
  player._requestMore = () => {
    if (allowScheduledPrefetch) requestMore();
  };

  let completed = 0;
  while (completed < totalChunks) {
    allowScheduledPrefetch = true;
    player._requestMore();
    allowScheduledPrefetch = false;
    assert.ok(pendingReads.length <= 4, "no more than four reads may be outstanding");
    assert.ok(pendingReads.every((read) => read.count <= chunkBytes));

    const batch = pendingReads.splice(0);
    assert.ok(batch.length > 0, "prefetch should make progress until payload is exhausted");
    for (const read of [...batch].reverse()) {
      read.resolve(new Uint8Array(read.count).buffer);
    }
    await new Promise((resolve) => setImmediate(resolve));
    const jobs = [...player.jobs.entries()];
    // Hold the scheduler while the simulated worker replies for this batch,
    // matching the real worker's one-batch-at-a-time transfer contract.
    player.readBatchPending = true;
    for (const [jobId, frames] of jobs) {
      player._handleWorkerMessage({
        type: "playback-chunk",
        generation: player.generation,
        jobId,
        frames,
        pcm: new Float32Array(frames * 2),
      });
      completed += 1;
    }
    player.readBatchPending = false;
    // Simulate the audio renderer consuming the queued frames between batches.
    player.queuedFrames = 0;
  }

  assert.equal(completed, totalChunks);
  assert.equal(peakOutstanding, 4);
  assert.ok(peakOutstandingBytes <= 4 * chunkBytes);
  assert.deepEqual(transferredOffsets, Array.from(
    { length: totalChunks }, (_, index) => index * chunkBytes,
  ));
  assert.equal(player.nextPayloadOffset, payloadSize);
  assert.equal(player.inFlightChunks, 0);
});


test("late prefetch completion after stop is discarded and cannot reach the worker", async () => {
  const player = new BdsRealtimePlayer();
  const pendingReads = [];
  const posted = [];
  player.active = true;
  player.generation = 52;
  player.info = {
    sampleRate: 48_000, osr: 64, payloadOffset: 172, payloadSize: 2 * 512 * 1024,
  };
  player.file = {
    slice(start, end) {
      return { arrayBuffer: () => new Promise((resolve) => pendingReads.push({ start, end, resolve })) };
    },
  };
  player.worker = { postMessage(message) { posted.push(message); }, terminate() {} };

  player._requestMore();
  assert.equal(pendingReads.length, 2);
  await player.stop("", { silent: true });
  for (const read of pendingReads) {
    read.resolve(new Uint8Array(read.end - read.start).buffer);
  }
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(player.active, false);
  assert.equal(player.readBatchPending, false);
  assert.equal(posted.length, 1, "only the explicit cancel message may be posted before termination");
  assert.equal(posted[0].type, "cancel");
});

test("a failed prefetch read stops playback without dispatching partial batch data", async () => {
  const player = new BdsRealtimePlayer();
  const pendingReads = [];
  const statuses = [];
  player.active = true;
  player.generation = 61;
  player.info = {
    sampleRate: 48_000, osr: 64, payloadOffset: 172, payloadSize: 2 * 512 * 1024,
  };
  player.file = {
    slice(start, end) {
      return {
        arrayBuffer: () => new Promise((resolve, reject) => {
          pendingReads.push({ start, end, resolve, reject });
        }),
      };
    },
  };
  const posted = [];
  player.worker = {
    postMessage(message) { posted.push(message); },
    terminate() {},
  };
  player.onStatus = (message) => statuses.push(message);

  player._requestMore();
  assert.equal(pendingReads.length, 2);
  pendingReads[0].reject(new Error("synthetic read failure"));
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(player.active, false);
  assert.equal(player.worker, null);
  assert.equal(posted.filter((message) => message.type === "play-decode").length, 0);
  assert.ok(statuses.some((message) => message.includes("Parallel payload read failed")));
});


test("a stale file-selection read cannot replace the most recently selected BDS file", async () => {
  const player = new BdsRealtimePlayer();
  let resolveOldHeader;
  const makeFile = (name, sampleRate, delayedHeader = false) => {
    const header = new Uint8Array(44);
    header.set([66, 68, 83, 49]);
    const view = new DataView(header.buffer);
    view.setUint16(4, 1, true);
    view.setUint16(6, 44, true);
    view.setUint32(8, sampleRate, true);
    view.setUint8(12, 16);
    view.setUint8(13, 2);
    view.setUint16(14, 32, true);
    view.setBigUint64(20, 1n, true);
    view.setBigUint64(28, 13n, true);
    view.setUint32(40, 2, true);
    const metadata = new TextEncoder().encode("{}");
    return {
      name, size: 59,
      slice(start, end) {
        const bytes = start === 0 ? header : metadata;
        const result = bytes.slice(0, end - start).buffer;
        return { arrayBuffer: () => start === 0 && delayedHeader
          ? new Promise((resolve) => { resolveOldHeader = () => resolve(result); })
          : Promise.resolve(result) };
      },
    };
  };
  const oldFile = makeFile("old.bds", 44_100, true);
  const newFile = makeFile("new.bds", 48_000);
  const oldSelection = player.setFile(oldFile);
  await new Promise((resolve) => setImmediate(resolve));
  const newSelection = player.setFile(newFile);
  await newSelection;
  resolveOldHeader();
  await oldSelection;

  assert.equal(player.file, newFile);
  assert.equal(player.info.sampleRate, 48_000);
});


test("stop during AudioContext resume prevents a stale start from creating a worker", async () => {
  const player = new BdsRealtimePlayer();
  let resolveResume;
  const workers = [];
  const originalAudioContext = globalThis.AudioContext;
  const originalWorker = globalThis.Worker;
  class FakeAudioContext {
    constructor(options) {
      this.sampleRate = options.sampleRate;
      this.destination = {};
      this.currentTime = 0;
      this.resume = () => new Promise((resolve) => { resolveResume = resolve; });
    }
    async close() { this.closed = true; }
  }
  globalThis.AudioContext = FakeAudioContext;
  globalThis.Worker = class { constructor() { workers.push(this); } };
  player.file = { name: "race.bds" };
  player.info = { sampleRate: 48_000, frameCount: 48_000 };
  player.supported = true;
  try {
    const starting = player.start();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(player.active, true);
    await player.stop("", { silent: true });
    resolveResume();
    await starting;
    assert.equal(player.active, false);
    assert.equal(player.worker, null);
    assert.equal(workers.length, 0);
  } finally {
    globalThis.AudioContext = originalAudioContext;
    globalThis.Worker = originalWorker;
  }
});


test("stop during pause-resume prevents a stale resume command", async () => {
  const player = new BdsRealtimePlayer();
  let resolveResume;
  const posted = [];
  const context = {
    resume: () => new Promise((resolve) => { resolveResume = resolve; }),
  };
  const node = { port: { postMessage: (message) => posted.push(message) } };
  player.active = true;
  player.loading = false;
  player.playing = false;
  player.context = context;
  player.node = node;
  const resuming = player.togglePause();
  await new Promise((resolve) => setImmediate(resolve));
  await player.stop("", { silent: true });
  resolveResume();
  await resuming;
  assert.equal(player.active, false);
  assert.equal(player.playing, false);
  assert.deepEqual(posted, [{ type: "stop" }]);
});

test("actual stale output-node handler cannot end a newer playback session", async () => {
  const player = new BdsRealtimePlayer();
  let endedCalls = 0;
  const workers = [];
  const contexts = [];
  const originalAudioContext = globalThis.AudioContext;
  const originalAudioWorkletNode = globalThis.AudioWorkletNode;
  const originalWorker = globalThis.Worker;

  class FakeAudioContext {
    constructor(options) {
      this.sampleRate = options.sampleRate;
      this.destination = {};
      this.currentTime = 0;
      this.audioWorklet = { addModule: async () => {} };
      this.closed = false;
      contexts.push(this);
    }
    async resume() {}
    createGain() {
      return { gain: { value: 1, setTargetAtTime() {} }, connect() {}, disconnect() {} };
    }
    async close() { this.closed = true; }
  }
  class FakeAudioWorkletNode {
    constructor() {
      this.port = { onmessage: null, postMessage() {} };
    }
    connect() {}
    disconnect() {}
  }
  class FakeWorker {
    constructor() { workers.push(this); }
    postMessage() {}
    terminate() {}
  }

  globalThis.AudioContext = FakeAudioContext;
  globalThis.AudioWorkletNode = FakeAudioWorkletNode;
  globalThis.Worker = FakeWorker;
  player.file = { name: "race.bds" };
  player.info = { sampleRate: 48_000, frameCount: 48_000 };
  player.supported = true;
  player.onEnded = () => { endedCalls += 1; };

  try {
    await player.start();
    const oldNode = player.node;
    const oldHandler = oldNode.port.onmessage;
    assert.equal(typeof oldHandler, "function");

    await player.stop("", { silent: true });
    await player.start();
    const newNode = player.node;
    const newWorker = player.worker;
    assert.notEqual(newNode, oldNode);
    assert.equal(player.active, true);

    oldHandler({ data: { type: "ended", playedFrames: 48_000, underruns: 0 } });

    assert.equal(player.active, true);
    assert.equal(player.node, newNode);
    assert.equal(player.worker, newWorker);
    assert.equal(endedCalls, 0);
    assert.equal(contexts[0].closed, true);
    assert.equal(contexts[1].closed, false);
  } finally {
    await player.stop("", { silent: true });
    globalThis.AudioContext = originalAudioContext;
    globalThis.AudioWorkletNode = originalAudioWorkletNode;
    globalThis.Worker = originalWorker;
  }
});
