import "./player.css";
import { BdsRealtimePlayer } from "./realtime-player.js";
import {
  createShuffleOrder,
  nextSequentialIndex,
  previousSequentialIndex,
} from "./queue-state.js";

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
const searchInput = $("#queue-search");
const shuffleButton = $("#shuffle");
const repeatButton = $("#repeat");
const clearButton = $("#clear-queue");
const dropHint = $("#drop-hint");

let tracks = [];
let currentIndex = -1;
let switching = false;
let shuffleEnabled = false;
let shuffleOrder = [];
let shuffleCursor = 0;
let repeatMode = "off";
let searchTerm = "";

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
  return file.name.toLowerCase().endsWith(".bds") ? file.name.slice(0, -4) : file.name;
}

function metadataFor(info, file) {
  const metadata = info?.metadata && typeof info.metadata === "object" ? info.metadata : {};
  const tags = metadata.tags && typeof metadata.tags === "object" ? metadata.tags : metadata;
  const title = [tags.title, metadata.title].find((value) => typeof value === "string" && value.trim());
  const artist = [tags.artist, tags.album_artist, metadata.artist].find(
    (value) => typeof value === "string" && value.trim(),
  );
  return {
    title: title || displayName(file),
    artist: artist || file.name,
  };
}

function syncShuffleOrder(startIndex = currentIndex) {
  shuffleOrder = createShuffleOrder(tracks.length, startIndex);
  shuffleCursor = 0;
}

function updateModeButtons() {
  shuffleButton.classList.toggle("active", shuffleEnabled);
  shuffleButton.setAttribute("aria-pressed", String(shuffleEnabled));
  shuffleButton.title = shuffleEnabled ? "Shuffle on" : "Shuffle off";
  shuffleButton.setAttribute("aria-label", shuffleButton.title);
  repeatButton.classList.toggle("active", repeatMode !== "off");
  repeatButton.dataset.mode = repeatMode;
  repeatButton.textContent = repeatMode === "one" ? "↻¹" : "↻";
  repeatButton.title = repeatMode === "off" ? "Repeat off"
    : repeatMode === "all" ? "Repeat queue" : "Repeat current track";
  repeatButton.setAttribute("aria-label", repeatButton.title);
  clearButton.disabled = tracks.length === 0 || switching;
}

function renderQueue() {
  countElement.textContent = `${tracks.length} TRACK${tracks.length === 1 ? "" : "S"}`;
  queueElement.replaceChildren();
  const visible = tracks
    .map((file, index) => ({ file, index }))
    .filter(({ file }) => file.name.toLocaleLowerCase().includes(searchTerm));
  if (visible.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = tracks.length === 0
      ? "Add a .bds file or drop tracks here."
      : "No tracks match your search.";
    queueElement.append(empty);
  }
  for (const { file, index } of visible) {
    const row = document.createElement("div");
    row.className = `queue-row${index === currentIndex ? " selected" : ""}`;

    const select = document.createElement("button");
    select.type = "button";
    select.className = "queue-select";
    select.disabled = switching;
    select.setAttribute("aria-current", index === currentIndex ? "true" : "false");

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

    const state = document.createElement("span");
    state.className = "queue-arrow";
    state.textContent = index === currentIndex ? "PLAYING" : "PLAY";
    select.append(number, details, state);
    select.addEventListener("click", () => void playTrack(index));

    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "queue-remove";
    remove.textContent = "×";
    remove.title = `Remove ${displayName(file)}`;
    remove.setAttribute("aria-label", remove.title);
    remove.disabled = switching;
    remove.addEventListener("click", () => void removeTrack(index));
    row.append(select, remove);
    queueElement.append(row);
  }
  updateModeButtons();
}

function setStatus(message) {
  statusElement.textContent = message;
}

function nextIndex(reason = "manual") {
  if (tracks.length === 0 || currentIndex < 0) return -1;
  if (reason === "ended" && repeatMode === "one") return currentIndex;
  if (shuffleEnabled && tracks.length > 1) {
    if (shuffleCursor + 1 < shuffleOrder.length) {
      shuffleCursor += 1;
      return shuffleOrder[shuffleCursor];
    }
    if (repeatMode === "all") {
      syncShuffleOrder(currentIndex);
      if (shuffleOrder.length > 1) {
        shuffleCursor = 1;
        return shuffleOrder[shuffleCursor];
      }
    }
    return -1;
  }
  if (reason === "ended" && repeatMode === "one") return currentIndex;
  return nextSequentialIndex(currentIndex, tracks.length, repeatMode);
}

function previousIndex() {
  if (tracks.length === 0 || currentIndex < 0) return -1;
  if (shuffleEnabled) {
    if (shuffleCursor > 0) {
      shuffleCursor -= 1;
      return shuffleOrder[shuffleCursor];
    }
    if (repeatMode === "all" && shuffleOrder.length > 1) {
      shuffleCursor = shuffleOrder.length - 1;
      return shuffleOrder[shuffleCursor];
    }
    return -1;
  }
  return previousSequentialIndex(currentIndex, tracks.length, repeatMode);
}

function canGoNext() {
  if (currentIndex < 0 || switching) return false;
  if (shuffleEnabled) {
    return shuffleCursor + 1 < shuffleOrder.length
      || (repeatMode === "all" && tracks.length > 1);
  }
  return currentIndex < tracks.length - 1 || repeatMode === "all";
}

function canGoPrevious() {
  if (currentIndex < 0 || switching) return false;
  if (shuffleEnabled) return shuffleCursor > 0 || repeatMode === "all";
  return currentIndex > 0 || repeatMode === "all";
}

async function playTrack(index, { preserveShuffle = false } = {}) {
  if (!Number.isInteger(index) || index < 0 || index >= tracks.length || switching) return;
  if (shuffleEnabled && !preserveShuffle) syncShuffleOrder(index);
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
  $(".progress").setAttribute("aria-valuenow", "0");
  bufferElement.textContent = "Reading header and metadata…";
  renderQueue();
  try {
    await player.stop("", { silent: true });
    const info = await player.setFile(file);
    if (!info) throw new Error("Could not read BDS1 metadata.");
    const tags = metadataFor(info, file);
    titleElement.textContent = tags.title;
    artistElement.textContent = tags.artist;
    codecElement.textContent = `BDS${info.osr === 32 ? "4" : "8"} · OSR${info.osr}`;
    rateElement.textContent = `${(info.sampleRate / 1000).toFixed(info.sampleRate % 1000 ? 1 : 0)} kHz`;
    depthElement.textContent = `${info.bitDepth}-bit`;
    const duration = info.frameCount / info.sampleRate;
    durationChip.textContent = formatTime(duration);
    durationElement.textContent = formatTime(duration);
    if (!player.supported) {
      throw new Error("This browser cannot play the file's sample rate directly. Try a browser that supports the exact AudioContext rate.");
    }
    player.setVolume(Number(volumeInput.value));
    await player.start();
  } catch (error) {
    setStatus(`Cannot play this track: ${error.message}`);
  } finally {
    switching = false;
    renderQueue();
    playButton.disabled = !player.supported || !player.active;
    previousButton.disabled = !canGoPrevious();
    nextButton.disabled = !canGoNext();
  }
}

async function removeTrack(index) {
  if (switching || index < 0 || index >= tracks.length) return;
  const wasCurrent = index === currentIndex;
  if (wasCurrent) await player.stop("", { silent: true });
  tracks.splice(index, 1);
  if (tracks.length === 0) {
    currentIndex = -1;
    titleElement.textContent = "Choose a BDS track";
    artistElement.textContent = "Your audio, decoded in real time.";
    codecElement.textContent = "BDS1";
    rateElement.textContent = "— kHz";
    depthElement.textContent = "— bit";
    durationChip.textContent = "00:00";
    elapsedElement.textContent = "00:00";
    durationElement.textContent = "00:00";
    progressFill.style.width = "0%";
    $(".progress").setAttribute("aria-valuenow", "0");
    bufferElement.textContent = "Realtime decoder · stereo PCM ring buffer · AudioWorklet output";
    setStatus("Queue is empty.");
  } else if (wasCurrent) {
    currentIndex = Math.min(index, tracks.length - 1);
  } else if (index < currentIndex) {
    currentIndex -= 1;
  }
  if (shuffleEnabled) syncShuffleOrder(currentIndex);
  renderQueue();
  if (wasCurrent && currentIndex >= 0) void playTrack(currentIndex, { preserveShuffle: true });
}

async function clearQueue() {
  if (switching || tracks.length === 0) return;
  switching = true;
  await player.stop("", { silent: true });
  tracks = [];
  currentIndex = -1;
  shuffleOrder = [];
  shuffleCursor = 0;
  switching = false;
  titleElement.textContent = "Choose a BDS track";
  artistElement.textContent = "Your audio, decoded in real time.";
  codecElement.textContent = "BDS1";
  rateElement.textContent = "— kHz";
  depthElement.textContent = "— bit";
  durationChip.textContent = "00:00";
  elapsedElement.textContent = "00:00";
  durationElement.textContent = "00:00";
  progressFill.style.width = "0%";
  $(".progress").setAttribute("aria-valuenow", "0");
  bufferElement.textContent = "Realtime decoder · stereo PCM ring buffer · AudioWorklet output";
  setStatus("Queue cleared.");
  renderQueue();
}

function addFiles(fileList) {
  const incoming = Array.from(fileList ?? [])
    .filter((file) => file.name.toLowerCase().endsWith(".bds"));
  const known = new Set(tracks.map((file) => `${file.name}|${file.size}|${file.lastModified}`));
  let added = 0;
  for (const file of incoming) {
    const key = `${file.name}|${file.size}|${file.lastModified}`;
    if (!known.has(key)) {
      tracks.push(file);
      known.add(key);
      added += 1;
    }
  }
  if (shuffleEnabled && added > 0) syncShuffleOrder(currentIndex);
  renderQueue();
  if (currentIndex < 0 && tracks.length > 0) void playTrack(0);
  else setStatus(added > 0
    ? `${added} track(s) added to the queue.`
    : "No new .bds tracks were added.");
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
    const percent = total > 0 ? Math.min(100, (elapsed / total) * 100) : 0;
    progressFill.style.width = `${percent}%`;
    $(".progress").setAttribute("aria-valuenow", String(Math.round(percent)));
    bufferElement.textContent = `Buffer ${queuedSeconds.toFixed(1)} s · ${underruns} underruns · CRC32 checking`;
  },
  onState: (state) => {
    playButton.disabled = currentIndex < 0 || switching || state.loading
      || (!state.active && !state.supported);
    playButton.textContent = state.loading ? "…" : state.active && state.playing ? "Ⅱ" : "▶";
    playButton.setAttribute("aria-label", state.active && state.playing ? "Pause" : "Play");
    playButton.title = state.active && state.playing ? "Pause" : "Play";
    previousButton.disabled = !canGoPrevious();
    nextButton.disabled = !canGoNext();
    renderQueue();
  },
  onEnded: () => {
    const next = nextIndex("ended");
    if (next >= 0) void playTrack(next, { preserveShuffle: true });
    else {
      setStatus("Queue finished.");
      progressFill.style.width = "100%";
    }
  },
});

fileInput.addEventListener("change", () => {
  addFiles(fileInput.files);
  fileInput.value = "";
});
playButton.addEventListener("click", async () => {
  if (player.active) await player.togglePause();
  else if (currentIndex >= 0) await playTrack(currentIndex, { preserveShuffle: true });
});
previousButton.addEventListener("click", () => {
  const previous = previousIndex();
  if (previous >= 0) void playTrack(previous, { preserveShuffle: true });
});
nextButton.addEventListener("click", () => {
  const next = nextIndex("manual");
  if (next >= 0) void playTrack(next, { preserveShuffle: true });
});
volumeInput.addEventListener("input", () => player.setVolume(Number(volumeInput.value)));
searchInput.addEventListener("input", () => {
  searchTerm = searchInput.value.trim().toLocaleLowerCase();
  renderQueue();
});
shuffleButton.addEventListener("click", () => {
  shuffleEnabled = !shuffleEnabled;
  if (shuffleEnabled) syncShuffleOrder(currentIndex);
  else { shuffleOrder = []; shuffleCursor = 0; }
  renderQueue();
});
repeatButton.addEventListener("click", () => {
  repeatMode = repeatMode === "off" ? "all" : repeatMode === "all" ? "one" : "off";
  renderQueue();
});
clearButton.addEventListener("click", () => void clearQueue());

const shell = $(".player-shell");
shell.addEventListener("dragenter", (event) => {
  if (!event.dataTransfer?.types?.includes("Files")) return;
  event.preventDefault();
  shell.classList.add("drag-active");
});
shell.addEventListener("dragover", (event) => {
  if (event.dataTransfer?.types?.includes("Files")) event.preventDefault();
});
shell.addEventListener("dragleave", (event) => {
  if (!shell.contains(event.relatedTarget)) shell.classList.remove("drag-active");
});
shell.addEventListener("drop", (event) => {
  event.preventDefault();
  shell.classList.remove("drag-active");
  addFiles(event.dataTransfer?.files);
});

window.addEventListener("keydown", (event) => {
  if (event.altKey || event.ctrlKey || event.metaKey || event.target instanceof HTMLInputElement) {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "o") {
      event.preventDefault();
      fileInput.click();
    }
    return;
  }
  if (event.code === "Space") {
    event.preventDefault();
    if (player.active) void player.togglePause();
    else if (currentIndex >= 0) void playTrack(currentIndex, { preserveShuffle: true });
  } else if (event.key === "ArrowRight") {
    event.preventDefault();
    const next = nextIndex("manual");
    if (next >= 0) void playTrack(next, { preserveShuffle: true });
  } else if (event.key === "ArrowLeft") {
    event.preventDefault();
    const previous = previousIndex();
    if (previous >= 0) void playTrack(previous, { preserveShuffle: true });
  }
});
window.addEventListener("pagehide", () => { void player.stop("", { silent: true }); });
renderQueue();
