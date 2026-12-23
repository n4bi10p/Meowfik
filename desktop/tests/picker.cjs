// Run with Playwright installed and CHROME set to a local Chromium executable.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { chromium } = require("playwright");

const read = file => readFileSync(join(__dirname, "../ui", file), "utf8");
const page = read("index.html")
  .replace("/*STYLES*/", () => read("style.css"))
  .replace("/*GLISSE*/", () => read("glass.bundle.js"))
  .replace("/*SCRIPT*/", () => read("app.js"));
let browser;
before(async () => { browser = await chromium.launch({ executablePath: process.env.CHROME }); });
after(async () => browser?.close());

async function open(t, options) {
  const p = await browser.newPage(options);
  t.after(() => p.close());
  p.setDefaultTimeout(2500);
  const errors = [];
  p.on("pageerror", e => errors.push(e.message));
  await p.evaluate(() => {
    window.submits = [];
    window.webkit = {messageHandlers:{meowfik:{postMessage: raw => {
      const {submit, after} = JSON.parse(raw);
      if (submit) window.submits.push(submit);
      return after ? [] : [{at:1,run:{id:"one",seq:1,state:"completed",before:3000,after:5000}}];
    }}}};
  });
  await p.setContent(page);
  await p.waitForSelector("#thread");
  t.after(() => assert.deepEqual(errors, []));
  return p;
}

const focused = p => p.evaluate(() => document.activeElement.id);
const expanded = p => p.locator("#presets").getAttribute("aria-expanded");
const position = async p => {
  const box = await p.locator("#guide").boundingBox();
  return box.y + box.height;
};

test("keyboard, nested Escape, caret preservation and commit", async t => {
  const p = await open(t, {viewport:{width:1180,height:760}});
  await p.locator("#prompt").fill("1500 ms");
  await p.locator("#prompt").evaluate(el => el.setSelectionRange(1,4));
  await p.keyboard.press("Tab");
  assert.equal(await focused(p), "help");
  await p.keyboard.press("Enter");
  assert.equal(await focused(p), "presets");
  await p.keyboard.press("Space");
  assert.equal(await expanded(p), "true");
  await p.keyboard.press("Escape");
  assert.equal(await expanded(p), "false");
  await p.keyboard.press("Escape");
  await p.waitForSelector("#guide", {state:"hidden"});
  assert.equal(await focused(p), "help");
  assert.deepEqual(await p.locator("#prompt").evaluate(el => [el.value,el.selectionStart,el.selectionEnd]),["1500 ms",1,4]);
  await p.keyboard.press("Space");
  await p.keyboard.press("Enter");
  await p.keyboard.press("Tab");
  await p.keyboard.press("ArrowDown");
  await p.keyboard.press("Enter");
  await p.waitForSelector("#guide", {state:"hidden"});
  assert.equal(await focused(p), "prompt");
  assert.equal(await p.inputValue("#prompt"), "5s");
  assert.deepEqual(await p.evaluate(() => window.submits), []);
});

for (const reducedMotion of ["no-preference","reduce"]) {
  test("touch, anchored expansion, reversal and outside dismissal · "+reducedMotion, async t => {
    const p = await open(t, {viewport:{width:360,height:520}, hasTouch:true, reducedMotion});
    const initial = await p.locator("#composer").boundingBox();
    await p.tap("#help");
    await p.waitForTimeout(220);
    const bottom = await position(p);
    await p.tap("#presets");
    if (reducedMotion === "reduce") {
      assert.equal(await p.evaluate(() => document.getAnimations().length), 0);
    }
    await p.tap("#presets");
    assert.equal(await expanded(p),"false");
    await p.tap("#presets");
    await p.waitForTimeout(280);
    assert.ok(Math.abs(await position(p)-bottom)<1);
    assert.deepEqual(await p.locator("#composer").boundingBox(),initial);
    assert.ok((await p.locator("#guide").boundingBox()).y >= 0);
    await p.tap("#presetList button:last-child");
    await p.waitForSelector("#guide", {state:"hidden"});
    assert.equal(await p.inputValue("#prompt"),"30s");
    await p.tap("#help");
    await p.touchscreen.tap(10,10);
    await p.waitForSelector("#guide", {state:"hidden"});
    assert.equal(await p.inputValue("#prompt"),"30s");
    assert.equal(await p.getAttribute("#help","aria-expanded"),"false");
    assert.deepEqual(await p.evaluate(() => window.submits),[]);
  });
}

test("smallest tile, interrupted close, focus loop and layout change", async t => {
  const p = await open(t, {viewport:{width:360,height:420},hasTouch:true});
  await p.tap("#help");
  await p.keyboard.press("Escape");
  await p.waitForSelector("#guide", {state:"hidden"});
  await p.tap("#help");
  await p.tap("#presets");
  await p.waitForTimeout(260);
  const box = await p.locator("#guide").boundingBox();
  assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= 360);
  const row = await p.locator("#presets").boundingBox();
  assert.ok(row.y + row.height <= box.y + box.height + 1);
  await p.keyboard.press("End");
  await p.keyboard.press("Tab");
  assert.equal(await focused(p),"closeGuide");
  await p.keyboard.press("Shift+Tab");
  assert.equal(await p.evaluate(() => document.activeElement.dataset.value),"30s");
  await p.setViewportSize({width:1160,height:740});
  await p.waitForFunction(() => Math.abs(document.querySelector("#guide").getBoundingClientRect().bottom
    - document.querySelector("#composer").getBoundingClientRect().top + 8) < 2);
  await p.keyboard.press("Control+n");
  assert.equal(await p.isVisible("#thread"),true);
  await p.tap("#closeGuide");
  await p.waitForSelector("#guide", {state:"hidden"});
  assert.deepEqual(await p.evaluate(() => window.submits),[]);
});

test("monochrome defaults, all swatches fit and touch changes only appearance", async t => {
  const p = await open(t,{viewport:{width:360,height:420},hasTouch:true});
  await p.keyboard.press("Control+n");
  await p.fill("#prompt","420ms");
  await p.tap("#options");
  const selected = () => p.locator("#themeName").textContent();
  assert.equal(await selected(),"Monochrome");
  const panel = await p.locator("#settings").boundingBox();
  for (const name of ["Ocean","Dusk","Ember","Solid","Monochrome"]) {
    const button = p.getByRole("radio",{name,exact:true});
    const box = await button.boundingBox();
    assert.ok(box.x >= panel.x && box.x + box.width <= panel.x + panel.width);
    await button.tap();
    await p.waitForFunction(label => document.getElementById("themeName").textContent === label, name);
    assert.equal(await button.getAttribute("aria-checked"),"true");
  }
  await p.tap("#settings .dismiss");
  assert.equal(await p.inputValue("#prompt"),"420ms");
  assert.deepEqual(await p.evaluate(() => window.submits),[]);
});

test("theme keys, focus return and reduced motion", async t => {
  const p = await open(t,{viewport:{width:1100,height:720},reducedMotion:"reduce"});
  await p.keyboard.press("Control+,");
  await p.keyboard.press("ArrowRight");
  await p.waitForFunction(() => document.documentElement.dataset.theme === "ocean");
  await p.keyboard.press("End");
  await p.waitForFunction(() => document.documentElement.dataset.theme === "solid");
  assert.equal(await p.isVisible("#silk"),false);
  await p.keyboard.press("Escape");
  assert.equal(await focused(p),"options");
  assert.deepEqual(await p.evaluate(() => window.submits),[]);
});
