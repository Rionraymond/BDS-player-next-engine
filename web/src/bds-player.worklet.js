class BdsRealtimeBufferProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.blocks = [];
    this.queuedFrames = 0;
    this.playedFrames = 0;
    this.totalFrames = Number(options.processorOptions?.totalFrames ?? 0);
    this.paused = true;
    this.ended = false;
    this.underruns = 0;
    this.reportFrames = 0;
    this.port.onmessage = (event) => this.handleMessage(event.data);
  }

  handleMessage(message) {
    if (message.type === "chunk") {
      if (!(message.pcm instanceof Float32Array)
          || !Number.isSafeInteger(message.frames)
          || message.frames < 0
          || message.pcm.length !== message.frames * 2) {
        this.port.postMessage({ type: "error", message: "Invalid stereo PCM playback block." });
        return;
      }
      if (message.frames > 0) {
        this.blocks.push({ id: message.id, pcm: message.pcm, frames: message.frames, offset: 0 });
        this.queuedFrames += message.frames;
      }
    } else if (message.type === "play") {
      this.paused = false;
    } else if (message.type === "pause") {
      this.paused = true;
    } else if (message.type === "end") {
      this.totalFrames = message.totalFrames;
      this.ended = true;
    } else if (message.type === "stop") {
      this.blocks = [];
      this.queuedFrames = 0;
      this.playedFrames = 0;
      this.totalFrames = 0;
      this.ended = true;
      this.paused = true;
    }
  }

  process(_inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length < 2) return true;
    const left = output[0];
    const right = output[1];
    left.fill(0);
    right.fill(0);

    if (!this.paused) {
      let destinationOffset = 0;
      while (destinationOffset < left.length && this.blocks.length > 0) {
        const block = this.blocks[0];
        const count = Math.min(left.length - destinationOffset, block.frames - block.offset);
        const sourceOffset = block.offset * 2;
        for (let index = 0; index < count; index += 1) {
          left[destinationOffset + index] = block.pcm[sourceOffset + index * 2];
          right[destinationOffset + index] = block.pcm[sourceOffset + index * 2 + 1];
        }
        block.offset += count;
        destinationOffset += count;
        this.queuedFrames -= count;
        this.playedFrames += count;
        if (block.offset >= block.frames) this.blocks.shift();
      }
      if (destinationOffset < left.length && !this.ended) this.underruns += 1;

      this.reportFrames += left.length;
      if (this.reportFrames >= Math.max(1, Math.round(globalThis.sampleRate * 0.25))) {
        this.reportFrames = 0;
        this.port.postMessage({
          type: "status",
          playedFrames: this.playedFrames,
          queuedFrames: this.queuedFrames,
          underruns: this.underruns,
        });
      }
    }

    if (this.ended && this.playedFrames >= this.totalFrames && this.blocks.length === 0) {
      this.port.postMessage({
        type: "ended",
        playedFrames: this.playedFrames,
        underruns: this.underruns,
      });
      return false;
    }
    return true;
  }
}

registerProcessor("bds-realtime-buffer", BdsRealtimeBufferProcessor);
