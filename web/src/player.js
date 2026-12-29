import "./player.css";
import { BdsRealtimePlayer } from "./realtime-player.js";

const $ = (selector) => document.querySelector(selector);
const fileInput = $("#tracks");
const queueElement = $("#queue");
const playButton = $("#play");
const previousButton = $("#previous");
const nextButton = $("#next");
const volumeInput = $("#volume");
const titleElement = $("#track-title");
const artistElement = $("#track-artist");
const codecElement = $("#codec-chip");
const rateElement = $("#rate-chip");
const depthElement = $("#depth-chip");
const durationChip = $("#duration-chip");
const elapsedElement = $("#elapsed");
const durationElement = $("#duration");
const progressFill = $("#progress-fill");
const statusElement = $("#status");
const bufferElement = $("#buffer-status");
const countElement = $("#track-count");

let tracks = [];
let currentIndex = -1;
let switching = false;

function formatTime(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "00:00";
  const value = Math.floor(seconds);
  const hours = Math.floor(value / 3600);
  const minutes = Math.floor((value % 3600) / 60);
  const secs = value % 60;
  return hours > 0
    ? `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}`
    : `${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

function displayName(file) {
  return file.name.replace(/\.bds$/i, "");
}

function renderQueue() {
  countElement.textContent = `${tracks.length} TRACK${tracks.length === 1 ? "" : "S"}`;
  queueElement.replaceChildren();
  if (tracks.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = "Your BDS tracks will appear here.";
    queueElement.append(empty);
    return;
  }
  tracks.forEach((file, index) => {
    const row = document.createElement("button");
    row.type = "button";
    row.className = `queue-row${index === currentIndex ? " selected" : ""}`;
    row.disabled = switching;
    const number = document.createElement("span");
    number.className = "queue-number";
    number.textContent = index === currentIndex ? "♫" : String(index + 1).padStart(2, "0");
    const details = document.createElement("span");
    details.className = "queue-details";
    const name = document.createElement("strong");
    name.textContent = displayName(file);
    const meta = document.createElement("small");
    meta.textContent = `${(file.size / (1024 * 1024)).toFixed(2)} MB · BDS1`;
    details.append(name, meta);
    const arrow = document.createElement("span");
    arrow.className = "queue-arrow";
    arrow.textContent = index === currentIndex ? "PLAYING" : "▶";
    row.append(number, details, arrow);
    row.addEventListener("click", () => void playTrack(index));
    queueElement.append(row);
  });
}

function setStatus(message) {
  statusElement.textContent = message;
}

const player = new BdsRealtimePlayer({
  onStatus: setStatus,
  onBuffer: (queuedSeconds, playedSeconds, underruns) => {
    if (currentIndex < 0) return;
    const info = player.info;
    const total = info ? info.frameCount / info.sampleRate : 0;
    const elapsed = Math.min(total, playedSeconds);
    elapsedElement.textContent = formatTime(elapsed);
    durationElement.textContent = formatTime(total);
    progressFill.style.width = total > 0 ? `${(elapsed / total) * 100}%` : "0%";
    bufferElement.textContent = `Buffer ${queuedSeconds.toFixed(1)} s · ${underruns} underruns · CRC32 verified`;
  },
  onState: (state) => {
    playButton.disabled = currentIndex < 0 || switching || state.loading || (!state.active && !state.supported);
    playButton.textContent = state.loading ? "…" : state.active && state.playing ? "Ⅱ" : "▶";
    playButton.setAttribute("aria-label", state.active && state.playing ? "Pause" : "Play");
    playButton.title = state.active && state.playing ? "Pause" : "Play";
    previousButton.disabled = currentIndex <= 0 || switching;
    nextButton.disabled = currentIndex < 0 || currentIndex >= tracks.length - 1 || switching;
    renderQueue();
  },
  onEnded: () => {
    if (currentIndex + 1 < tracks.length) void playTrack(currentIndex + 1);
    else {
      setStatus("Queue finished.");
      progressFill.style.width = "100%";
    }
  },
});

async function playTrack(index) {
  if (!Number.isInteger(index) || index < 0 || index >= tracks.length || switching) return;
  switching = true;
  currentIndex = index;
  const file = tracks[index];
  titleElement.textContent = displayName(file);
  artistElement.textContent = file.name;
  codecElement.textContent = "BDS1 · CHECKING";
  rateElement.textContent = "— kHz";
  depthElement.textContent = "— bit";
  durationChip.textContent = "00:00";
  elapsedElement.textContent = "00:00";
  durationElement.textContent = "00:00";
  progressFill.style.width = "0%";
  bufferElement.textContent = "Reading header and metadata…";
  renderQueue();
  try {
    await player.stop("", { silent: true });
    const info = await player.setFile(file);
    if (!info) throw new Error("Could not read BDS1 metadata.");
    codecElement.textContent = `BDS${info.osr === 32 ? "4" : "8"} · OSR${info.osr}`;
    rateElement.textContent = `${(info.sampleRate / 1000).toFixed(info.sampleRate % 1000 ? 1 : 0)} kHz`;
    depthElement.textContent = `${info.bitDepth}-bit`;
    const duration = info.frameCount / info.sampleRate;
    durationChip.textContent = formatTime(duration);
    durationElement.textContent = formatTime(duration);
    if (!player.supported) throw new Error("This browser does not support direct AudioWorklet playback at the file's sample rate.");
    player.setVolume(Number(volumeInput.value));
    await player.start();
  } catch (error) {
    setStatus(`Cannot play this track: ${error.message}`);
  } finally {
    switching = false;
    renderQueue();
    playButton.disabled = !player.supported || !player.active;
    previousButton.disabled = currentIndex <= 0;
    nextButton.disabled = currentIndex >= tracks.length - 1;
  }
}

fileInput.addEventListener("change", () => {
  const incoming = Array.from(fileInput.files ?? []).filter((file) => file.name.toLowerCase().endsWith(".bds"));
  const known = new Set(tracks.map((file) => `${file.name}|${file.size}|${file.lastModified}`));
  for (const file of incoming) {
    const key = `${file.name}|${file.size}|${file.lastModified}`;
    if (!known.has(key)) {
      tracks.push(file);
      known.add(key);
    }
  }
  fileInput.value = "";
  renderQueue();
  if (currentIndex < 0 && tracks.length > 0) void playTrack(0);
  else setStatus(`${incoming.length} file(s) added. Select a track to play.`);
});

playButton.addEventListener("click", async () => {
  if (player.active) await player.togglePause();
  else if (currentIndex >= 0) await playTrack(currentIndex);
});
previousButton.addEventListener("click", () => void playTrack(currentIndex - 1));
nextButton.addEventListener("click", () => void playTrack(currentIndex + 1));
volumeInput.addEventListener("input", () => player.setVolume(Number(volumeInput.value)));
window.addEventListener("pagehide", () => { void player.stop("", { silent: true }); });
renderQueue();
