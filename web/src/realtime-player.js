import { parseBdsHeader } from "./bds.js";
import { ScriptProcessorFallback } from "./script-processor-fallback.js";

const PLAYBACK_CHUNK_BYTES = 512 * 1024;
const PLAYBACK_MAX_IN_FLIGHT = 4;
const PLAYBACK_TARGET_BUFFER_SECONDS = 10;
const PLAYBACK_PREBUFFER_SECONDS = 2;
const MAX_STREAM_SAMPLE_RATE = 192_000;

export class BdsRealtimePlayer {
  constructor({ onStatus = () => {}, onBuffer = () => {}, onState = () => {}, onEnded = () => {} } = {}) {
    this.onStatus = onStatus;
    this.onBuffer = onBuffer;
    this.onState = onState;
    this.onEnded = onEnded;
    this.gain = null;
    this.volume = 1;
    this.file = null;
    this.fileSelectionGeneration = 0;
    this.info = null;
    this.supported = false;
    this.active = false;
    this.loading = false;
    this.playing = false;
    this.generation = 0;
    this.worker = null;
    this.context = null;
    this.node = null;
    this.nextPayloadOffset = 0;
    this.nextJobId = 1;
    this.inFlightChunks = 0;
    this.inFlightFrames = 0;
    this.readBatchPending = false;
    this.jobs = new Map();
    this.queuedFrames = 0;
    this.playedFrames = 0;
    this.totalFrames = 0;
    this.underruns = 0;
    this.clippedSamples = 0;
    this.decodeDone = false;
    this.finishRequested = false;
    this.playRequested = false;
  }

  async setFile(file) {
    const selection = ++this.fileSelectionGeneration;
    await this.stop("", { silent: true });
    if (selection !== this.fileSelectionGeneration) return null;
    this.file = file;
    this.info = null;
    this.supported = false;
    if (!file || !file.name?.toLowerCase().endsWith(".bds")) {
      this._emitState();
      return null;
    }
    try {
      const headerBytes = new Uint8Array(await file.slice(0, 44).arrayBuffer());
      if (selection !== this.fileSelectionGeneration || this.file !== file) return null;
      if (headerBytes.byteLength !== 44) throw new Error("BDS1 header is truncated.");
      const metadataSize = new DataView(
        headerBytes.buffer, headerBytes.byteOffset, headerBytes.byteLength,
      ).getUint32(40, true);
      if (metadataSize === 0 || metadataSize > 1024 * 1024) {
        throw new Error("BDS1 metadata size is invalid.");
      }
      const metadataBytes = new Uint8Array(
        await file.slice(44, 44 + metadataSize).arrayBuffer(),
      );
      if (selection !== this.fileSelectionGeneration || this.file !== file) return null;
      if (metadataBytes.byteLength !== metadataSize) {
        throw new Error("BDS1 metadata is truncated.");
      }
      this.info = parseBdsHeader(headerBytes, metadataBytes, file.size);
      this.supported = this.info.sampleRate >= 8_000
        && this.info.sampleRate <= MAX_STREAM_SAMPLE_RATE
        && typeof AudioContext !== "undefined"
        && ((typeof AudioWorkletNode !== "undefined")
          || typeof AudioContext.prototype.createScriptProcessor === "function");
      this.onStatus(this.supported
        ? `Ready for direct playback · ${this.info.sampleRate.toLocaleString()} Hz · BDS${this.info.osr === 32 ? 4 : 8}`
        : `Direct playback requires a browser audio queue and a sample rate from 8–192 kHz. Use Preview for this file.`);
    } catch (error) {
      if (selection !== this.fileSelectionGeneration || this.file !== file) return null;
      this.info = null;
      this.supported = false;
      this.onStatus(`Streaming playback unavailable: ${error.message}`);
    }
    if (selection !== this.fileSelectionGeneration || this.file !== file) return null;
    this._emitState();
    return this.info;
  }

  async start() {
    if (!this.file || !this.info || !this.supported || this.active) return;
    let context;
    try {
      context = new AudioContext({
        sampleRate: this.info.sampleRate,
        latencyHint: "interactive",
      });
    } catch (error) {
      this.onStatus(`This browser cannot create an audio context at ${this.info.sampleRate} Hz: ${error.message}`);
      return;
    }
    if (context.sampleRate !== this.info.sampleRate) {
      await context.close();
      this.onStatus(`Browser selected ${context.sampleRate} Hz instead of the file's ${this.info.sampleRate} Hz. Use Preview instead.`);
      return;
    }

    this.context = context;
    this.generation += 1;
    const generation = this.generation;
    this._resetPlaybackCounters();
    this.active = true;
    this.loading = true;
    this.playing = false;
    this.playRequested = true;
    this._emitState();
    const resumePromise = context.resume();

    try {
      await resumePromise;
      // stop() invalidates this generation while browser promises may still settle.
      if (generation !== this.generation || !this.active || this.context !== context) return;
      this.gain = context.createGain();
      this.gain.gain.value = this.volume;
      if (typeof AudioWorkletNode !== "undefined" && context.audioWorklet) {
        try {
          await context.audioWorklet.addModule(new URL("./bds-player.worklet.js", import.meta.url));
          if (generation !== this.generation || !this.active || this.context !== context) return;
          this.node = new AudioWorkletNode(context, "bds-realtime-buffer", {
            numberOfInputs: 0,
            numberOfOutputs: 1,
            outputChannelCount: [2],
            processorOptions: { totalFrames: this.info.frameCount },
          });
        } catch (workletError) {
          if (generation !== this.generation || !this.active || this.context !== context) return;
          if (typeof context.createScriptProcessor !== "function") throw workletError;
          this.onStatus("AudioWorklet unavailable; using compatibility audio queue.");
          this.node = new ScriptProcessorFallback(context, this.info.frameCount);
        }
      } else {
        this.onStatus("Using compatibility audio queue for this browser origin.");
        this.node = new ScriptProcessorFallback(context, this.info.frameCount);
      }
      if (generation !== this.generation || !this.active || this.context !== context) return;
      this.node.connect(this.gain);
      this.gain.connect(context.destination);
      const outputNode = this.node;
      this.node.port.onmessage = (event) => {
        if (generation === this.generation && this.node === outputNode) {
          this._handleWorkletMessage(event.data);
        }
      };

      this.worker = new Worker(new URL("./encoder.worker.js", import.meta.url), { type: "module" });
      this.worker.onmessage = (event) => this._handleWorkerMessage(event.data);
      this.worker.onerror = (event) => {
        if (generation === this.generation) {
          void this.stop(`Streaming worker failed: ${event.message || "unknown error"}`);
        }
      };
      this.worker.postMessage({
        type: "play-init",
        file: this.file,
        generation,
      });
      this.onStatus("Starting playback; CRC32 is being checked continuously in the background…");
    } catch (error) {
      if (generation === this.generation) {
        await this.stop(`Streaming playback could not start: ${error.message}`);
      }
    }
  }

  setVolume(value) {
    const volume = Number(value);
    if (!Number.isFinite(volume)) return;
    this.volume = Math.max(0, Math.min(1, volume));
    if (this.gain && this.context) {
      this.gain.gain.setTargetAtTime(this.volume, this.context.currentTime, 0.015);
    }
  }

  async togglePause() {
    if (!this.active || !this.node || !this.context || this.loading) return;
    const generation = this.generation;
    const context = this.context;
    const node = this.node;
    if (this.playing) {
      this.node.port.postMessage({ type: "pause" });
      this.playing = false;
      this.onStatus("Playback paused.");
    } else {
      await context.resume();
      if (generation !== this.generation || !this.active
          || this.context !== context || this.node !== node) return;
      node.port.postMessage({ type: "play" });
      this.playing = true;
      this.onStatus("Playback resumed.");
    }
    this._emitState();
  }

  async stop(message = "Playback stopped.", { silent = false } = {}) {
    this.generation += 1;
    if (this.worker) {
      try { this.worker.postMessage({ type: "cancel" }); } catch (_) { /* worker may already be closing */ }
      this.worker.terminate();
    }
    this.worker = null;
    if (this.node) {
      try { this.node.port.postMessage({ type: "stop" }); } catch (_) { /* node may already be closed */ }
      try { this.node.disconnect(); } catch (_) { /* already disconnected */ }
    }
    this.node = null;
    if (this.gain) {
      try { this.gain.disconnect(); } catch (_) { /* already disconnected */ }
    }
    this.gain = null;
    if (this.context) {
      try { await this.context.close(); } catch (_) { /* preserve caller state */ }
    }
    this.context = null;
    this.active = false;
    this.loading = false;
    this.playing = false;
    this._resetPlaybackCounters();
    this._emitState();
    this.onBuffer(0, 0, 0);
    if (!silent && message) this.onStatus(message);
  }

  _resetPlaybackCounters() {
    this.nextPayloadOffset = 0;
    this.nextJobId = 1;
    this.inFlightChunks = 0;
    this.inFlightFrames = 0;
    this.readBatchPending = false;
    this.jobs.clear();
    this.queuedFrames = 0;
    this.playedFrames = 0;
    this.totalFrames = this.info?.frameCount ?? 0;
    this.underruns = 0;
    this.clippedSamples = 0;
    this.decodeDone = false;
    this.finishRequested = false;
    this.playRequested = false;
  }

  _emitState() {
    this.onState({
      active: this.active,
      loading: this.loading,
      playing: this.playing,
      paused: this.active && !this.playing,
      supported: this.supported,
    });
  }

  _updateBuffer() {
    const sampleRate = this.info?.sampleRate ?? 1;
    this.onBuffer(
      this.queuedFrames / sampleRate,
      this.playedFrames / sampleRate,
      this.underruns,
    );
  }

  _requestMore() {
    if (!this.active || !this.worker || !this.info || this.decodeDone
        || this.finishRequested || this.readBatchPending) return;
    const targetFrames = this.info.sampleRate * PLAYBACK_TARGET_BUFFER_SECONDS;
    const estimatedQueuedFrames = this.queuedFrames + this.inFlightFrames;
    if (this.nextPayloadOffset >= this.info.payloadSize) {
      if (this.inFlightChunks === 0 && !this.finishRequested) {
        this.finishRequested = true;
        this.worker.postMessage({ type: "play-finish", generation: this.generation });
      }
      return;
    }
    if (estimatedQueuedFrames >= targetFrames || this.inFlightChunks >= PLAYBACK_MAX_IN_FLIGHT) return;

    // Read a bounded batch concurrently, then transfer it in file order.
    // The stateful radix-3/FIR decoder still consumes chunks sequentially.
    const generation = this.generation;
    const batch = [];
    let batchFrames = estimatedQueuedFrames;
    while (this.nextPayloadOffset < this.info.payloadSize
        && this.inFlightChunks < PLAYBACK_MAX_IN_FLIGHT
        && batchFrames < targetFrames) {
      const count = Math.min(PLAYBACK_CHUNK_BYTES, this.info.payloadSize - this.nextPayloadOffset);
      const offset = this.nextPayloadOffset;
      const jobId = this.nextJobId++;
      const estimate = Math.ceil((count * 5) / (2 * this.info.osr));
      this.nextPayloadOffset += count;
      this.inFlightChunks += 1;
      this.inFlightFrames += estimate;
      batchFrames += estimate;
      this.jobs.set(jobId, estimate);
      batch.push({ jobId, offset, count });
    }
    if (batch.length === 0) return;
    this.readBatchPending = true;
    Promise.all(batch.map(async (job) => {
      const buffer = await this.file.slice(
        this.info.payloadOffset + job.offset,
        this.info.payloadOffset + job.offset + job.count,
      ).arrayBuffer();
      if (buffer.byteLength !== job.count) {
        throw new Error("BDS1 payload became truncated during parallel read.");
      }
      return { ...job, bytes: new Uint8Array(buffer) };
    })).then((ready) => {
      if (!this.active || generation !== this.generation || !this.worker) return;
      for (const job of ready) {
        this.worker.postMessage({
          type: "play-decode",
          generation,
          jobId: job.jobId,
          offset: job.offset,
          count: job.count,
          bytes: job.bytes,
        }, [job.bytes.buffer]);
      }
    }).catch((error) => {
      if (this.active && generation === this.generation) {
        void this.stop(`Parallel payload read failed: ${error.message}`);
      }
    }).finally(() => {
      if (generation === this.generation) {
        this.readBatchPending = false;
        this._requestMore();
      }
    });
  }

  _maybeStart() {
    if (!this.playRequested || !this.node || !this.info) return;
    const prebufferFrames = this.info.sampleRate * PLAYBACK_PREBUFFER_SECONDS;
    if (this.queuedFrames >= prebufferFrames || (this.decodeDone && this.queuedFrames > 0)) {
      this.node.port.postMessage({ type: "play" });
      this.playing = true;
      this.playRequested = false;
      this.loading = false;
      this.onStatus("Playing BDS1 · CRC32 check running in background · adaptive buffer active.");
      this._emitState();
    }
  }

  _handleWorkerMessage(message) {
    if (!this.active || message.generation !== this.generation) return;
    if (message.type === "playback-progress") {
      if (message.phase === "integrity") {
        this.onStatus(`Validating BDS1 CRC32 · ${message.percent}%`);
      } else {
        this.onStatus(`Decoding BDS1 · ${message.percent}%`);
      }
    } else if (message.type === "playback-ready") {
      // Keep controls locked until _maybeStart confirms the prebuffer is ready.
      this.onStatus("Decoder ready. Filling the adaptive playback buffer; CRC32 check runs during playback…");
      this._emitState();
      this._requestMore();
    } else if (message.type === "playback-chunk") {
      this.inFlightChunks = Math.max(0, this.inFlightChunks - 1);
      const estimate = this.jobs.get(message.jobId) ?? 0;
      this.jobs.delete(message.jobId);
      this.inFlightFrames = Math.max(0, this.inFlightFrames - estimate);
      this.queuedFrames += message.frames;
      this.clippedSamples += message.clippedSamples ?? 0;
      if (message.frames > 0 && this.node) {
        this.node.port.postMessage({
          type: "chunk",
          id: message.jobId,
          frames: message.frames,
          pcm: message.pcm,
        }, [message.pcm.buffer]);
      }
      this._maybeStart();
      this._updateBuffer();
      this._requestMore();
    } else if (message.type === "playback-tail") {
      this.queuedFrames += message.frames;
      this.clippedSamples += message.clippedSamples ?? 0;
      if (message.frames > 0 && this.node) {
        this.node.port.postMessage({
          type: "chunk",
          id: "tail",
          frames: message.frames,
          pcm: message.pcm,
        }, [message.pcm.buffer]);
      }
      this._maybeStart();
      this._updateBuffer();
    } else if (message.type === "playback-done") {
      this.decodeDone = true;
      this.totalFrames = message.framesEmitted;
      this.clippedSamples = message.clippedSamples ?? this.clippedSamples;
      this.node?.port.postMessage({ type: "end", totalFrames: this.totalFrames });
      this.onStatus("Decoding finished. Draining the playback buffer…");
      this._maybeStart();
    } else if (message.type === "playback-cancelled") {
      void this.stop("Playback cancelled.");
    } else if (message.type === "error") {
      void this.stop(`Playback error: ${message.message}`);
    }
  }

  _handleWorkletMessage(message) {
    if (!this.active) return;
    if (message.type === "status") {
      this.playedFrames = message.playedFrames;
      this.queuedFrames = message.queuedFrames;
      this.underruns = message.underruns;
      this._updateBuffer();
      this._requestMore();
    } else if (message.type === "ended") {
      const summary = `Playback complete · CRC32 verified · ${this.underruns} buffer underruns · ${this.clippedSamples} clipped samples`;
      void this.stop(summary).then(() => this.onEnded());
    } else if (message.type === "error") {
      void this.stop(`AudioWorklet error: ${message.message}`);
    }
  }
}
