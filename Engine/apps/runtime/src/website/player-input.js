"use strict";

// Each runtime applies its own render limit to the requested physical pixels.
function gameViewport(canvas) {
  const ratio = window.devicePixelRatio || 1;
  return [canvas.clientWidth, canvas.clientHeight].map(size => Math.max(1, Math.round(size * ratio)));
}

let lastPresented = null;
let slowFrames = 0;
let fastFrames = 0;
let renderScale = 1;
function recordPresentation(timestamp, slowMs = 45, fastMs = 36) {
  const elapsed = timestamp - lastPresented;
  slowFrames = lastPresented !== null && elapsed > slowMs ? slowFrames + 1 : 0;
  fastFrames = lastPresented !== null && elapsed < fastMs ? fastFrames + 1 : 0;
  lastPresented = timestamp;
  // Drop quality quickly under load, then require sustained recovery before raising it.
  if (slowFrames >= 8 || fastFrames >= 90) {
    renderScale = Math.max(0.25, Math.min(1, renderScale + (slowFrames >= 8 ? -0.125 : 0.125)));
    slowFrames = fastFrames = 0;
  }
}
function renderSize(canvas) {
  const [width, height] = gameViewport(canvas);
  const edge = Math.max(width, height);
  // Match the engine's edge and area budgets before adapting to frame pacing.
  const limit = Math.min(1, 7680 / edge, Math.sqrt((7680 * 4320) / (width * height)));
  const scale = Math.min(limit, Math.max(960 / edge, limit * renderScale));
  return [width, height].map(size => Math.max(1, Math.floor(size * scale)));
}

function createGameInput(canvas, maxEvents = 1024) {
  const keys = new Set();
  // W3C standard mapping, indexed by Gamepad.buttons position.
  const padButtons = ['South', 'East', 'West', 'North', 'LeftBumper', 'RightBumper', 'LeftTrigger', 'RightTrigger', 'Select', 'Start', 'LeftStick', 'RightStick', 'DPadUp', 'DPadDown', 'DPadLeft', 'DPadRight'];
  function heldKeys() {
    const held = new Set(keys);
    if (!document.hasFocus() || document.hidden || document.activeElement !== canvas) return [...held];
    let pads;
    try {
      pads = navigator.getGamepads?.() ?? [];
    } catch {
      return [...held]; // Permissions Policy may disable gamepads.
    }
    for (const pad of pads) {
      if (!pad?.connected || pad.mapping !== "standard") continue;
      padButtons.forEach((name, index) => {
        if (pad.buttons[index]?.pressed) held.add("Gamepad" + name);
      });
    }
    return [...held];
  }
  const heldPointers = new Set();
  const pointers = [];
  const mouse = [];
  let reset = false;

  function clearInput() {
    keys.clear();
    heldPointers.clear();
    pointers.length = 0;
    mouse.length = 0;
    reset = true;
  }

  window.addEventListener("blur", clearInput);
  canvas.addEventListener("blur", clearInput);
  document.addEventListener("visibilitychange", clearInput);

  for (const [type, down] of [["keydown", true], ["keyup", false]]) {
    canvas.addEventListener(type, event => {
      event.preventDefault();
      const key = event.key === " " ? "Space" : event.key.length === 1 ? event.key.toUpperCase() : event.key;
      for (const name of [event.code, key]) {
        if (name) down ? keys.add(name) : keys.delete(name);
      }
    });
  }

  function gamePosition(event) {
    const { left, top, width, height } = canvas.getBoundingClientRect();
    const x = width ? (event.clientX - left) / width : -1;
    const y = height ? (event.clientY - top) / height : -1;
    return { position: [x, y], inside: x >= 0 && x <= 1 && y >= 0 && y <= 1, width, height };
  }

  // PointerEvent.button indexes this table; PointerEvent.buttons is a bitmask.
  const buttons = [["left", 1], ["middle", 4], ["right", 2], ["back", 8], ["forward", 16]];
  for (const [type, phase] of [
    ["pointerdown", "start"], ["pointermove", "move"], ["pointerup", "end"],
    ["pointercancel", "cancel"], ["lostpointercapture", "cancel"],
  ]) {
    canvas.addEventListener(type, event => {
      const { pointerId, pointerType } = event;
      const isMouse = pointerType === "mouse";
      const buttonChange = isMouse && buttons[event.button];
      if (phase === "move" && !buttonChange && !heldPointers.has(pointerId)) return;
      if (pointers.length + mouse.length >= maxEvents) { clearInput(); return; }

      const { position, inside } = gamePosition(event);
      let pointerPhase = phase;
      if (isMouse) {
        if (phase === "cancel") {
          mouse.push("CancelMouse");
        } else if (buttonChange) {
          // Changes to additional buttons arrive as pointermove while a button is held.
          const [button, mask] = buttonChange;
          const down = (event.buttons & mask) !== 0;
          if (down && inside) {
            canvas.focus();
            canvas.setPointerCapture(pointerId);
          }
          mouse.push({ MouseButton: { button, down, inside } });
          if (button === "left") pointerPhase = down ? "start" : "end";
          else if (phase !== "move") return;
        }
      }

      if (pointerPhase === "start") {
        if (!inside) return;
        if (!isMouse) {
          canvas.focus();
          canvas.setPointerCapture(pointerId);
        }
        heldPointers.add(pointerId);
      }
      if (!heldPointers.has(pointerId)) return;
      pointers.push({
        id: String(pointerId), device: pointerType === "touch" ? "touch" : "mouse",
        phase: pointerPhase, position, pressure: event.pressure || 1,
        aspect: canvas.width / canvas.height,
      });
      if (pointerPhase === "end" || pointerPhase === "cancel") heldPointers.delete(pointerId);
      event.preventDefault();
    });
  }

  for (const type of ["contextmenu", "auxclick"]) {
    canvas.addEventListener(type, event => {
      if (gamePosition(event).inside) event.preventDefault();
    });
  }

  canvas.addEventListener("wheel", event => {
    const { inside, width, height } = gamePosition(event);
    if (!inside) return;
    event.preventDefault();
    if (pointers.length + mouse.length >= maxEvents) { clearInput(); return; }
    const mode = event.deltaMode;
    // Match the desktop API's 40 logical pixels per line, positive right and up.
    const xScale = mode === WheelEvent.DOM_DELTA_LINE ? 1 : (mode === WheelEvent.DOM_DELTA_PAGE ? width : 1) / 40;
    const yScale = mode === WheelEvent.DOM_DELTA_LINE ? 1 : (mode === WheelEvent.DOM_DELTA_PAGE ? height : 1) / 40;
    mouse.push({ MouseWheel: { x: event.deltaX * xScale, y: -event.deltaY * yScale } });
  }, { passive: false });

  return () => {
    const input = { keys: heldKeys(), pointers: pointers.splice(0), mouse: mouse.splice(0), reset };
    reset = false;
    return input;
  };
}
