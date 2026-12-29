// Exercise the shipped loader in a browser without requiring a compiled game runtime.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { after, before, test } from "node:test";
import { chromium } from "playwright";

const source = new URL("../../apps/editor/src/project_build/", import.meta.url);
const playerInput = await readFile(new URL("../../apps/runtime/src/website/player-input.js", import.meta.url), "utf8");
let browser;
before(async () => {
  browser = await chromium.launch({ executablePath: process.env.RUSTIC_CHROMIUM || undefined, headless: true, args: ["--no-sandbox", "--disable-dev-shm-usage"] });
});
after(async () => { await browser?.close(); });

async function openPlayer(t, { base = "/", deviceScaleFactor = 1, missingRuntime = false, badManifest = false, sequenced = false, direct = false, responsive = false } = {}) {
  const context = await browser.newContext({ hasTouch: true, deviceScaleFactor });
  t.after(() => context.close());
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.route("http://game.test/**", async route => {
    const pathname = new URL(route.request().url()).pathname;
    if (!pathname.startsWith(base)) return route.fulfill({ status: 404 });
    const path = pathname.slice(base.length - 1);
    if (path === "/" || path === "/player.js") {
      await route.fulfill({
        contentType: path === "/" ? "text/html" : "text/javascript",
        body: path === "/" ? await readFile(new URL("player.html", source)) : playerInput + await readFile(new URL("player.js", source), "utf8"),
      });
    } else if (path === "/game-info.json") {
      await route.fulfill({ json: { name: "Test Game" } });
    } else if (path === "/game-files.json" && !badManifest) {
      await route.fulfill({ json: [] });
    } else if (path === "/rustic-browser.js" && !missingRuntime) {
      await route.fulfill({ contentType: "text/javascript", body: `
        const files = new Map();
        Module.FS = {
          stat(path) { if (!files.has(path)) throw new Error('Missing file'); },
          readFile(path) { return files.get(path); },
          writeFile(path, bytes) { files.set(path, bytes); },
        };
        window.mockTicks = 0;
        window.mockInputs = [];
        window.mockSequence = 1;
        Module._rustic_tick = (width, height) => {
          window.mockTicks++;
          const input = JSON.parse(files.get('/input.json'));
          if (input.mouse?.length || input.pointers.length || input.reset) mockInputs.push(input);
          const size = ${responsive} ? [width, height] : [16, 9];
          files.set('/frame.json', JSON.stringify(${sequenced} ? [...size, mockSequence] : size));
          const pixels = new Uint8Array(size[0] * size[1] * 4 + 8).subarray(4, -4);
          const color = mockSequence === 1 ? [255,0,0,255] : [0,255,0,255];
          for (let i = 0; i < pixels.length; i += 4) pixels.set(color, i);
          if (${direct}) {
            Module.HEAPU8 = new Uint8Array(pixels.buffer);
            files.set('/frame.json', JSON.stringify([...size, mockSequence, pixels.byteOffset, pixels.byteLength]));
          } else {
            files.set('/frame.rgba', pixels);
          }
        };
        Module.addRunDependency = () => {};
        Module.removeRunDependency = () => Module.onRuntimeInitialized();
        Module.preRun.forEach(callback => callback());
      ` });
    } else {
      await route.fulfill({ status: 404, body: "Not found" });
    }
  });
  await page.goto("http://game.test" + base);
  return page;
}

test("loads the HTML5 player under a portal subdirectory", async t => {
  const page = await openPlayer(t, { base: "/games/demo/" });
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  assert.equal(await page.title(), "Test Game");
});

test("loads and renders automatically without a player menu or loading overlay", async t => {
  const page = await openPlayer(t);
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  assert.equal(await page.getByRole("button").count(), 0);
  assert.equal(await page.locator("#status").isVisible(), false);
  assert.equal(await page.locator("#game").evaluate(canvas => canvas === document.activeElement), true);
  assert.deepEqual(await page.locator("#game").evaluate(canvas => [...canvas.getContext("2d").getImageData(0, 0, 1, 1).data]), [255, 0, 0, 255]);
  assert.equal(await page.evaluate(() => audio), undefined, "Audio should wait for a gesture");
  await page.keyboard.press("Space");
  await page.waitForFunction(() => audio?.state === "running");
  const firstAudio = await page.evaluateHandle(() => audio);
  await page.touchscreen.tap(100, 100);
  assert.equal(await page.evaluate(first => audio === first, firstAudio), true, "Gestures must reuse the audio context");
});

test("a first tap also enables sound without a launch button", async t => {
  const page = await openPlayer(t);
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  await page.touchscreen.tap(100, 100);
  await page.waitForFunction(() => audio?.state === "running");
});

test("a missing runtime displays an actionable error automatically", async t => {
  const page = await openPlayer(t, { missingRuntime: true });
  await page.waitForFunction(() => !document.getElementById("status").hidden);
  assert.match(await page.locator("#status").textContent(), /Browser runtime is missing/);
});

test("a missing game manifest displays an error instead of starting gameplay", async t => {
  const page = await openPlayer(t, { badManifest: true });
  await page.waitForFunction(() => !document.getElementById("status").hidden);
  assert.match(await page.locator("#status").textContent(), /Game file manifest is missing/);
  assert.equal(await page.locator("#game").getAttribute("data-frame"), null);
});


for (const direct of [false, true]) test(`presents each sequence once using ${direct ? "a replaced WASM heap" : "legacy files"}`, async t => {
  const page = await openPlayer(t, { sequenced: true, direct });
  await page.waitForFunction(() => window.mockTicks > 5);
  assert.equal(await page.locator("#game").getAttribute("data-frame"), "1");
  await page.evaluate(() => { window.mockSequence = 2; });
  await page.waitForFunction(() => document.getElementById("game").dataset.frame === "2");
  assert.deepEqual(await page.locator("#game").evaluate(canvas =>
    [...canvas.getContext("2d").getImageData(0, 0, 1, 1).data]), [0, 255, 0, 255]);
});

test("forwards mouse buttons, wheel, and primary drag events to the WASM runtime", async t => {
  const page = await openPlayer(t);
  await page.setViewportSize({ width: 640, height: 480 });
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  await page.locator("#game").evaluate(canvas => {
    canvas.style.width = "600px";
    canvas.style.height = "360px";
  });

  await page.mouse.click(320, 20);
  await page.mouse.move(320, 240);
  await page.mouse.down({ button: "right" });
  await page.mouse.down({ button: "left" });
  await page.mouse.move(320, 20);
  await page.mouse.up({ button: "left" });
  await page.mouse.up({ button: "right" });
  await page.mouse.move(320, 240);
  await page.mouse.wheel(-40, 80);
  await page.waitForFunction(() => mockInputs.some(input => input.mouse.some(event => event.MouseWheel)));

  const inputs = await page.evaluate(() => mockInputs.splice(0));
  const mouse = inputs.flatMap(input => input.mouse);
  assert.deepEqual(
    mouse.flatMap(event => event.MouseButton ? [event.MouseButton] : []),
    [
      { button: "right", down: true, inside: true },
      { button: "left", down: true, inside: true },
      { button: "left", down: false, inside: false },
      { button: "right", down: false, inside: false },
    ],
  );
  assert.deepEqual(mouse.find(event => event.MouseWheel).MouseWheel, { x: -1, y: -2 });
  const pointers = inputs.flatMap(input => input.pointers);
  assert.deepEqual(pointers.map(event => event.phase), ["start", "move", "end"]);
  assert.deepEqual(pointers[0].position, [0.5, 0.5]);
  assert.ok(pointers[2].position[1] < 0);

  await page.mouse.down();
  await page.waitForFunction(() => mockInputs.some(input =>
    input.mouse.some(event => event.MouseButton?.down)));
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.waitForFunction(() => mockInputs.some(input => input.reset));
  await page.mouse.up();
  await page.touchscreen.tap(320, 240);
  await page.waitForFunction(() => mockInputs.some(input =>
    input.pointers.some(event => event.device === "touch" && event.phase === "end")));
  const afterBlur = await page.evaluate(() => mockInputs.slice(mockInputs.findIndex(input => input.reset)));
  assert.ok(afterBlur.flatMap(input => input.pointers).every(event => event.device === "touch"));
  assert.ok(afterBlur.flatMap(input => input.mouse).every(event => !event.MouseButton?.down));
});

test("static games render tall and wide viewports without a fixed aspect ratio", async t => {
  const page = await openPlayer(t, { responsive: true });
  for (const [width, height] of [[300, 500], [1600, 400]]) {
    await page.setViewportSize({ width, height });
    const expected = [width, height];
    await page.waitForFunction(([w, h]) => {
      const canvas = document.getElementById("game");
      return canvas.width === w && canvas.height === h;
    }, expected);
    await page.mouse.click(width - 5, height - 5);
    await page.waitForFunction(aspect => mockInputs.some(input => input.pointers.some(event =>
      event.phase === "end" && event.aspect === aspect && event.position.every(value => value > 0.9)
    )), expected[0] / expected[1]);
  }
});

test("static frames follow display density after resizing", async t => {
  const page = await openPlayer(t, { responsive: true, deviceScaleFactor: 2 });
  await page.setViewportSize({ width: 800, height: 450 });
  await page.waitForFunction(() => {
    const canvas = document.getElementById("game");
    return canvas.width === 1600 && canvas.height === 900;
  });
});

test("controller buttons share the keyboard snapshot and clear on disconnect", async t => {
  const page = await openPlayer(t);
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  await page.keyboard.down("KeyW");
  await page.evaluate(() => {
    const pad = { connected: true, mapping: "standard", buttons: [{ pressed: true }] };
    navigator.getGamepads = () => [null, pad];
  });
  await page.waitForFunction(() => {
    const { keys } = JSON.parse(Module.FS.readFile("/input.json"));
    return keys.includes("GamepadSouth") && keys.includes("KeyW");
  });
  await page.evaluate(() => { navigator.getGamepads = () => []; });
  await page.waitForFunction(() => {
    const { keys } = JSON.parse(Module.FS.readFile("/input.json"));
    return !keys.includes("GamepadSouth") && keys.includes("KeyW");
  });
});

test("sustained slow frames lower resolution and stable playback restores it", async t => {
  const page = await openPlayer(t);
  await page.waitForFunction(() => document.getElementById("game").dataset.frame);
  const sizes = await page.evaluate(() => {
    const view = { clientWidth: 1920, clientHeight: 1080 };
    let time = performance.now();
    lastPresented = null;
    renderScale = 1;
    recordPresentation(time);
    function present(count, interval) {
      for (let i = 0; i < count; i++) recordPresentation(time += interval);
      return renderSize(view);
    }
    return [present(7, 60), present(1, 60), present(89, 33), present(1, 33)];
  });
  assert.deepEqual(sizes, [[1920, 1080], [1680, 945], [1680, 945], [1920, 1080]]);
});

test("8K sizing preserves wide, tall and square views without oversized allocations", async t => {
  const page = await openPlayer(t);
  const sizes = await page.evaluate(() => {
    renderScale = 1;
    return [[7680, 4320], [4320, 7680], [15360, 4320], [8000, 8000]]
      .map(([clientWidth, clientHeight]) => renderSize({ clientWidth, clientHeight }));
  });
  assert.deepEqual(sizes, [[7680, 4320], [4320, 7680], [7680, 2160], [5760, 5760]]);
});
