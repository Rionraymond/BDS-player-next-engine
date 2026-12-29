export function createShuffleOrder(trackCount, currentIndex, random = Math.random) {
  if (!Number.isInteger(trackCount) || trackCount < 0) return [];
  if (trackCount === 0) return [];
  const current = Number.isInteger(currentIndex) && currentIndex >= 0 && currentIndex < trackCount
    ? currentIndex
    : 0;
  const remaining = Array.from({ length: trackCount }, (_, index) => index)
    .filter((index) => index !== current);
  for (let index = remaining.length - 1; index > 0; index -= 1) {
    const value = Number(random());
    const safe = Number.isFinite(value) ? Math.min(0.999999999, Math.max(0, value)) : 0;
    const swapIndex = Math.floor(safe * (index + 1));
    [remaining[index], remaining[swapIndex]] = [remaining[swapIndex], remaining[index]];
  }
  return [current, ...remaining];
}

export function nextSequentialIndex(currentIndex, trackCount, repeatMode = "off") {
  if (!Number.isInteger(trackCount) || trackCount < 1
      || !Number.isInteger(currentIndex) || currentIndex < 0 || currentIndex >= trackCount) {
    return -1;
  }
  if (currentIndex + 1 < trackCount) return currentIndex + 1;
  return repeatMode === "all" ? 0 : -1;
}

export function previousSequentialIndex(currentIndex, trackCount, repeatMode = "off") {
  if (!Number.isInteger(trackCount) || trackCount < 1
      || !Number.isInteger(currentIndex) || currentIndex < 0 || currentIndex >= trackCount) {
    return -1;
  }
  if (currentIndex > 0) return currentIndex - 1;
  return repeatMode === "all" ? trackCount - 1 : -1;
}
