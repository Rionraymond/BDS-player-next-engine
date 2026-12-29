import test from "node:test";
import assert from "node:assert/strict";
import { ScriptProcessorFallback } from "../src/script-processor-fallback.js";

function makeContext() {
  const node = {
    onaudioprocess: null,
    connect(destination) { this.destination = destination; },
    disconnect() { this.disconnected = true; },
  };
  return {
    node,
    createScriptProcessor(size, inputs, outputs) {
      assert.equal(size, 4096);
      assert.equal(inputs, 0);
      assert.equal(outputs, 2);
      return node;
    },
  };
}

function render(node, frames = 128, sampleRate = 48_000) {
  const channels = [new Float32Array(frames), new Float32Array(frames)];
  node.onaudioprocess({
    outputBuffer: {
      sampleRate,
      getChannelData(index) { return channels[index]; },
    },
  });
  return channels;
}

test("fallback queue preserves stereo order and drains buffered chunks", () => {
  const context = makeContext();
  const player = new ScriptProcessorFallback(context, 4);
  const messages = [];
  player.port.onmessage = (event) => messages.push(event.data);
  player.port.postMessage({
    type: "chunk",
    id: 1,
    frames: 4,
    pcm: new Float32Array([0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4]),
  });
  player.port.postMessage({ type: "play" });
  const [left, right] = render(context.node);
  assert.ok(Math.abs(left[0] - 0.1) < 1e-6);
  assert.ok(Math.abs(right[0] + 0.1) < 1e-6);
  assert.ok(Math.abs(left[3] - 0.4) < 1e-6);
  assert.ok(Math.abs(right[3] + 0.4) < 1e-6);
  assert.equal(player.playedFrames, 4);
  player.port.postMessage({ type: "end", totalFrames: 4 });
  render(context.node);
  assert.equal(messages.at(-1).type, "ended");
});

test("fallback pause retains queue and stop clears it", () => {
  const context = makeContext();
  const player = new ScriptProcessorFallback(context, 4);
  player.port.postMessage({
    type: "chunk", id: 2, frames: 2, pcm: new Float32Array([0.5, -0.5, 0.6, -0.6]),
  });
  render(context.node);
  assert.equal(player.playedFrames, 0);
  player.port.postMessage({ type: "play" });
  render(context.node);
  assert.equal(player.playedFrames, 2);
  player.port.postMessage({ type: "stop" });
  assert.equal(player.queuedFrames, 0);
  assert.equal(player.playedFrames, 0);
  player.disconnect();
  assert.equal(context.node.disconnected, true);
});


test("fallback preserves a partially consumed stereo block across render callbacks", () => {
  const context = makeContext();
  const player = new ScriptProcessorFallback(context, 3);
  player.port.postMessage({
    type: "chunk", id: 3, frames: 3,
    pcm: new Float32Array([0.1, -0.1, 0.2, -0.2, 0.3, -0.3]),
  });
  player.port.postMessage({ type: "play" });
  const first = render(context.node, 2);
  assert.ok(Math.abs(first[0][0] - 0.1) < 1e-6);
  assert.ok(Math.abs(first[0][1] - 0.2) < 1e-6);
  assert.ok(Math.abs(first[1][0] + 0.1) < 1e-6);
  assert.ok(Math.abs(first[1][1] + 0.2) < 1e-6);
  assert.equal(player.queuedFrames, 1);
  const second = render(context.node, 2);
  assert.ok(Math.abs(second[0][0] - 0.3) < 1e-6);
  assert.ok(Math.abs(second[1][0] + 0.3) < 1e-6);
  assert.equal(player.queuedFrames, 0);
});

test("fallback counts underruns and emits ended only once after all frames drain", () => {
  const context = makeContext();
  const player = new ScriptProcessorFallback(context, 2);
  const messages = [];
  player.port.onmessage = (event) => messages.push(event.data);
  player.port.postMessage({ type: "play" });
  render(context.node, 4);
  assert.equal(player.underruns, 1);
  player.port.postMessage({
    type: "chunk", id: 4, frames: 2, pcm: new Float32Array([0.2, -0.2, 0.3, -0.3]),
  });
  player.port.postMessage({ type: "end", totalFrames: 2 });
  render(context.node, 4);
  render(context.node, 4);
  assert.equal(messages.filter((message) => message.type === "ended").length, 1);
});

test("fallback rejects malformed stereo blocks without queueing them", () => {
  const context = makeContext();
  const player = new ScriptProcessorFallback(context, 2);
  const messages = [];
  player.port.onmessage = (event) => messages.push(event.data);
  player.port.postMessage({ type: "chunk", frames: 2, pcm: new Float32Array([1, 2, 3]) });
  assert.equal(player.queuedFrames, 0);
  assert.equal(messages[0].type, "error");
});
