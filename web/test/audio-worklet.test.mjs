import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";

const source = await readFile(new URL("../src/bds-player.worklet.js", import.meta.url), "utf8");

function makeProcessor(totalFrames = 8, rate = 48_000) {
  let Processor;
  class FakeAudioWorkletProcessor {
    constructor() {
      this.messages = [];
      this.port = {
        onmessage: null,
        postMessage: (message) => this.messages.push(message),
      };
    }
  }
  const context = {
    AudioWorkletProcessor: FakeAudioWorkletProcessor,
    registerProcessor(_name, processor) { Processor = processor; },
    sampleRate: rate,
    Float32Array,
  };
  vm.runInNewContext(source, context, { filename: "bds-player.worklet.js" });
  const processor = new Processor({ processorOptions: { totalFrames } });
  const render = (frames = 4) => {
    const channels = [new Float32Array(frames), new Float32Array(frames)];
    processor.process([], [channels]);
    return channels;
  };
  return { processor, render };
}

test("AudioWorklet preserves stereo order across partial block consumption", () => {
  const { processor, render } = makeProcessor(4);
  processor.handleMessage({
    type: "chunk", id: 1, frames: 3,
    pcm: new Float32Array([0.1, -0.1, 0.2, -0.2, 0.3, -0.3]),
  });
  processor.handleMessage({ type: "play" });
  const first = render(2);
  assert.ok(Math.abs(first[0][0] - 0.1) < 1e-6);
  assert.ok(Math.abs(first[0][1] - 0.2) < 1e-6);
  assert.ok(Math.abs(first[1][0] + 0.1) < 1e-6);
  assert.ok(Math.abs(first[1][1] + 0.2) < 1e-6);
  assert.equal(processor.queuedFrames, 1);
  const second = render(2);
  assert.ok(Math.abs(second[0][0] - 0.3) < 1e-6);
  assert.ok(Math.abs(second[1][0] + 0.3) < 1e-6);
  assert.equal(processor.queuedFrames, 0);
});

test("AudioWorklet pause holds queued audio and outputs silence", () => {
  const { processor, render } = makeProcessor(2);
  processor.handleMessage({
    type: "chunk", id: 2, frames: 2, pcm: new Float32Array([0.4, -0.4, 0.5, -0.5]),
  });
  processor.handleMessage({ type: "pause" });
  const paused = render(2);
  assert.deepEqual(Array.from(paused[0]), [0, 0]);
  assert.equal(processor.queuedFrames, 2);
  processor.handleMessage({ type: "play" });
  const resumed = render(2);
  assert.ok(Math.abs(resumed[0][1] - 0.5) < 1e-6);
  assert.equal(processor.queuedFrames, 0);
});

test("AudioWorklet counts underruns but does not report one after end-of-stream", () => {
  const { processor, render } = makeProcessor(2);
  processor.handleMessage({ type: "play" });
  render(4);
  assert.equal(processor.underruns, 1);
  processor.handleMessage({ type: "end", totalFrames: 0 });
  render(4);
  assert.equal(processor.messages.filter((m) => m.type === "ended").length, 1);
  assert.equal(processor.underruns, 1);
});

test("AudioWorklet rejects malformed stereo blocks", () => {
  const { processor } = makeProcessor();
  processor.handleMessage({ type: "chunk", frames: 2, pcm: new Float32Array([1, 2, 3]) });
  assert.equal(processor.messages.length, 1);
  assert.equal(processor.messages[0].type, "error");
});
