/** Compatibility audio queue for browsers where AudioWorklet cannot load (notably file:// origins). */
export class ScriptProcessorFallback {
  constructor(context, totalFrames) {
    this.blocks = [];
    this.queuedFrames = 0;
    this.playedFrames = 0;
    this.totalFrames = totalFrames;
    this.paused = true;
    this.ended = false;
    this.underruns = 0;
    this.reportFrames = 0;
    this.finishedMessageSent = false;
    this.node = context.createScriptProcessor(4096, 0, 2);
    this.port = {
      onmessage: null,
      postMessage: (message) => this._handleMessage(message),
    };
    this.node.onaudioprocess = (event) => this._process(event.outputBuffer);
  }

  connect(destination) { this.node.connect(destination); }
  disconnect() {
    this.node.onaudioprocess = null;
    try { this.node.disconnect(); } catch (_) { /* already disconnected */ }
    this.blocks = [];
    this.queuedFrames = 0;
  }

  _emit(message) {
    this.port.onmessage?.({ data: message });
  }

  _handleMessage(message) {
    if (message.type === "chunk") {
      if (!(message.pcm instanceof Float32Array)
          || !Number.isSafeInteger(message.frames)
          || message.frames < 0
          || message.pcm.length !== message.frames * 2) {
        this._emit({ type: "error", message: "Invalid stereo PCM fallback block." });
        return;
      }
      if (message.frames > 0) {
        this.blocks.push({ pcm: message.pcm, frames: message.frames, offset: 0 });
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

  _process(output) {
    const left = output.getChannelData(0);
    const right = output.getChannelData(1);
    left.fill(0);
    right.fill(0);
    if (!this.paused) {
      let destinationOffset = 0;
      while (destinationOffset < left.length && this.blocks.length > 0) {
        const block = this.blocks[0];
        const count = Math.min(left.length - destinationOffset, block.frames - block.offset);
        const sourceOffset = block.offset * 2;
        for (let i = 0; i < count; i += 1) {
          left[destinationOffset + i] = block.pcm[sourceOffset + i * 2];
          right[destinationOffset + i] = block.pcm[sourceOffset + i * 2 + 1];
        }
        block.offset += count;
        destinationOffset += count;
        this.queuedFrames -= count;
        this.playedFrames += count;
        if (block.offset >= block.frames) this.blocks.shift();
      }
      if (destinationOffset < left.length && !this.ended) this.underruns += 1;
      this.reportFrames += left.length;
      if (this.reportFrames >= Math.max(1, Math.round(output.sampleRate * 0.25))) {
        this.reportFrames = 0;
        this._emit({
          type: "status",
          playedFrames: this.playedFrames,
          queuedFrames: this.queuedFrames,
          underruns: this.underruns,
        });
      }
    }
    if (this.ended && this.playedFrames >= this.totalFrames
        && this.blocks.length === 0 && !this.finishedMessageSent) {
      this.finishedMessageSent = true;
      this._emit({ type: "ended", playedFrames: this.playedFrames, underruns: this.underruns });
    }
  }
}
