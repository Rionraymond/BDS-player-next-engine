BDS PLAYER — WINDOWS LOCAL PACKAGE

1. Extract the entire ZIP to a normal folder.
2. Double-click Start-BDS.bat.
3. Open http://127.0.0.1:5173/player.html in a modern browser.
4. Keep the black PowerShell window open while using the player.
5. Press Ctrl+C in that window to stop the server.

LOCAL-ONLY: The server binds to 127.0.0.1 (this computer), not your
Wi-Fi/LAN address. It does not upload music or host the player publicly.
Your browser reads the files you choose locally.

REQUIREMENTS
- Windows 10/11 with Windows PowerShell 5.1 or newer.
- A modern browser with WebAssembly and AudioWorklet support.
- No Node.js, npm, Rust, or internet connection is required after the
  package has been downloaded and extracted.

NOTES
- This is an experimental BDS1 v1 .bds player.
- Automated CI tests and production compilation do not replace testing
  playback on every Windows/browser/audio-device combination.
- CRC32 is finalized after the final payload block; late-file corruption
  may have reached playback before the final integrity result is known.
- WAV/DSF conversion is not included in this player package.

If port 5173 is already in use, close the other local server and retry.
