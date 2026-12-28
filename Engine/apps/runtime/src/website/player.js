"use strict";
const canvas = document.getElementById("game");
const status = document.getElementById("status");
const context = canvas.getContext("2d");
fetch("game-info.json").then(r => r.json()).then(info => { document.title = info.name; }).catch(() => {});
// Bound the event batch to fit within the host's 64 KiB message limit.
const takeInput = createGameInput(canvas, 256);
let audio;
let nextAudioTime = 0;
let running = true;
function fail(error) {
  running = false;
  status.textContent = `Game could not run: ${error?.message || String(error)}`;
  status.hidden = false;
  socket?.close();
}
function enableAudio() {
  try {
    audio ??= new AudioContext();
    if (audio.state === "suspended") audio.resume().catch(() => {});
  } catch { /* Graphics and gameplay remain available without an audio device. */ }
}
// Browsers require a player gesture for sound, but gameplay starts immediately.
canvas.addEventListener("pointerdown", enableAudio);
canvas.addEventListener("keydown", enableAudio);
function playAudio(bytes) {
  if (!audio || audio.state !== "running" || bytes.length < 8) return;
  if (nextAudioTime > audio.currentTime + 0.3) return;
  const samples = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = Math.floor(bytes.length / 8);
  const buffer = audio.createBuffer(2, count, 48000);
  for (let channel = 0; channel < 2; channel++) {
    const destination = buffer.getChannelData(channel);
    for (let i = 0; i < count; i++) destination[i] = samples.getFloat32((i * 2 + channel) * 4, true);
  }
  const source = audio.createBufferSource();
  source.buffer = buffer;
  source.connect(audio.destination);
  const when = Math.max(audio.currentTime + 0.02, nextAudioTime);
  source.start(when);
  nextAudioTime = when + buffer.duration;
}
const url = new URL("play", location.href);
url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
const socket = new WebSocket(url);
socket.binaryType = "arraybuffer";
let waiting = false;
function sendInput() {
  if (!running || waiting || socket.readyState !== WebSocket.OPEN) return;
  const input = takeInput();
  input.viewport = renderSize(canvas);
  socket.send(JSON.stringify(input));
  waiting = true;
}
socket.addEventListener("open", () => { canvas.focus(); sendInput(); });
socket.addEventListener("error", () => fail(new Error("Could not connect to the game host.")));
socket.addEventListener("close", () => { if (running) fail(new Error("Connection closed. Reload to start a new game.")); });
socket.addEventListener("message", async event => {
  if (!running) return;
  try {
    if (typeof event.data === "string") throw new Error(JSON.parse(event.data).error || "Unexpected game response");
    const bytes = new Uint8Array(event.data);
    if (bytes.length < 16) throw new Error("Incomplete game frame");
    const header = new DataView(event.data);
    const width = header.getUint32(0, true), height = header.getUint32(4, true);
    const pixels = header.getUint32(8, true), samples = header.getUint32(12, true);
    if (!width || !height || width > 7680 || height > 7680 || width * height > 7680 * 4320 || samples > 48000 || pixels > 134217728 || bytes.length !== 16 + pixels + samples * 4) throw new Error("Invalid game frame");
    if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
    const bitmap = await createImageBitmap(new Blob([bytes.subarray(16, 16 + pixels)], { type: "image/png" }));
    if (running) context.drawImage(bitmap, 0, 0, width, height);
    bitmap.close();
    // Hosted frames include network latency and the host targets 30 fps.
    recordPresentation(performance.now(), 85, 55);
    playAudio(bytes.subarray(16 + pixels));
    waiting = false;
    // The server already paces frames. Keep one request in flight without waiting for vsync.
    if (document.hidden) requestAnimationFrame(sendInput);
    else sendInput();
  } catch (error) { fail(error); }
});
window.addEventListener("pagehide", () => { running = false; socket.close(); });
