"use strict";
const $ = id => document.getElementById(id);
const bridge = request => window.webkit.messageHandlers.meowfik.postMessage(JSON.stringify(request));
const narrow = matchMedia("(max-width:850px)");
const labels = {
  pending:"Needs approval", queued:"Approved", applied:"Applied", completed:"Completed",
  denied:"Denied", expired:"Expired", cancelled:"Cancelled"
};
const active = run => ["pending","queued","applied"].includes(run?.state);
const duration = ms => ms % 1000 === 0 ? (ms / 1000) + "s" : ms + " ms";
const stamp = at => new Date(at*1000).toLocaleTimeString([], {hour:"2-digit",minute:"2-digit"});
const runs = new Map();
let cursor = 0, latest = null, selected = null, initialized = false;
const current = () => runs.get(selected)?.run;
function error(text = "") {
  $("error").hidden = !text;
  $("error").textContent = text;
}
function panel(id) {
  for (const el of document.querySelectorAll("section.popover")) {
    el.hidden = el.id === id ? !el.hidden : true;
  }
  $("options").setAttribute("aria-expanded",String(!$("settings").hidden));
  if (!$("settings").hidden) $("themes").querySelector('[aria-checked="true"]')?.focus();
}
function sidebar(show) {
  document.body.classList.toggle("open", narrow.matches && show);
  document.body.classList.toggle("collapsed", !narrow.matches && !show);
  $("shade").hidden = !(narrow.matches && show);
  $("toggle").setAttribute("aria-expanded", show);
}
function select(id) {
  selected = id;
  panel();
  if (narrow.matches) sidebar(false);
  error();
  render();
  document.querySelector(".scroll").scrollTop = 0;
}
function renderList() {
  const list = $("runs");
  const query = $("search").value.trim().toLowerCase();
  list.replaceChildren();
  for (const {run, at} of [...runs.values()].reverse()) {
    const name = "Timeout to " + duration(run.after);
    if (![name,run.id,run.after,labels[run.state]].join(" ").toLowerCase().includes(query)) continue;
    const button = document.createElement("button");
    const title = document.createElement("span");
    const time = document.createElement("time");
    title.textContent = name;
    time.textContent = stamp(at);
    button.className = run.state;
    button.title = labels[run.state] + " · " + run.id;
    button.setAttribute("aria-current",run.id === selected);
    button.append(document.createElement("i"),title,time);
    button.onclick = () => select(run.id);
    list.append(button);
  }
  if (!list.children.length) {
    const empty = document.createElement("p");
    empty.textContent = query ? "No matching runs" : "No runs yet";
    list.append(empty);
  }
}
function countdown() {
  const run = current();
  if (run?.state !== "pending") { $("timer").textContent = ""; return; }
  const left = Math.max(0, Math.ceil(run.expires - Date.now()/1000));
  $("timer").textContent = Math.floor(left/60) + ":" + String(left%60).padStart(2,"0");
  $("allow").disabled = $("deny").disabled = !left;
}
function render() {
  renderList();
  const record = runs.get(selected);
  const run = record?.run;
  $("thread").hidden = !run;
  $("draft").hidden = !!run;
  $("suggestions").hidden = !!run;
  document.querySelector("main").classList.toggle("home", !run);
  $("title").textContent = run ? "Retry timeout" : "New run";
  $("history").disabled = !run;
  $("events").replaceChildren();
  $("send").disabled = active(latest);
  $("resume").hidden = !active(latest);
  $("send").title = active(latest) ? "Finish the current review to send" : "Propose timeout";
  if (!run) return;
  $("question").textContent = "Set the timeout to " + duration(run.after) + ".";
  $("time").textContent = stamp(record.at);
  $("before").textContent = run.before;
  $("after").textContent = run.after;
  const done = ["completed","applied"].includes(run.state);
  $("answer").textContent = done ? "Updated the timeout in the local demo." :
    active(run) ? "The current timeout is " + duration(run.before) + ". Here’s the proposed change." :
    "The proposed change was " + labels[run.state].toLowerCase() + ". The timeout stayed at " + duration(run.before) + ".";
  $("status").className = run.state;
  $("status").textContent = labels[run.state];
  $("actions").hidden = run.state !== "pending";
  $("retry").hidden = done || active(latest);
  countdown();
  for (const event of record.events) {
    const line = document.createElement("p"), time = document.createElement("time");
    time.textContent = new Date(event.at*1000).toLocaleTimeString();
    line.append(time,"#" + event.run.seq + "  " + labels[event.run.state]);
    $("events").append(line);
  }
}
// A click during a poll must wait for the new cursor, never disappear.
let inFlight = null;
function sync(submit) {
  if (inFlight && !submit) return inFlight;
  const task = (inFlight || Promise.resolve()).then(() => exchange(submit));
  inFlight = task;
  return task.finally(() => { if (inFlight === task) inFlight = null; });
}
async function exchange(submit) {
  try {
    const events = await bridge({action:"sync",after:cursor,submit});
    const following = selected === latest?.id;
    for (const event of events) {
      const {run,at} = event;
      const entry = runs.get(run.id) || {at,events:[]};
      entry.run = run;
      entry.events.push(event);
      runs.set(run.id,entry);
      latest = run;
      cursor = run.seq;
    }
    $("connection").textContent = "Local session";
    $("connection").parentNode.classList.remove("offline");
    const resume = !initialized && latest?.state !== "expired";
    const incoming = !selected && events.length && active(latest) && !$("prompt").value;
    if (submit || following || resume || incoming) selected = latest?.id ?? null;
    if (submit) {
      error();
      if (submit.method === "demo.timeout") $("prompt").value = "";
    }
    if (events.length || !initialized || submit) render();
    initialized = true;
  } catch (e) {
    error(e.message || String(e));
    if (!submit) {
      $("connection").textContent = "Sync failed";
      $("connection").parentNode.classList.add("offline");
    }
  }
}
function propose(ms) {
  if (active(latest)) {
    select(latest.id);
    error("Finish this review first. Your draft is saved in the composer.");
    return;
  }
  if (!Number.isSafeInteger(ms) || ms<1 || ms>600000) return error("Enter 1–600000 ms. Try “5s” or “1500 ms”.");
  sync({method:"demo.timeout",params:{timeout_ms:ms}});
}
function decide(allow) {
  if (current()?.state === "pending") sync({method:"approvals.decide",params:{run_id:selected,allow}});
}
$("composer").onsubmit = e => {
  e.preventDefault();
  const match = /^(?:set (?:the )?timeout (?:to )?)?(\d+)\s*(ms|s|seconds?)?\.?$/i.exec($("prompt").value.trim());
  propose(match ? Number(match[1]) * (/^s/i.test(match[2]) ? 1000 : 1) : NaN);
};
$("allow").onclick = () => decide(true);
$("deny").onclick = () => decide(false);
$("retry").onclick = () => propose(current().after);
$("prompt").oninput = () => error();
$("newRun").onclick = () => { select(null); $("prompt").focus(); };
$("resume").onclick = () => select(latest.id);
function fillDraft(value) {
  $("prompt").value = value;
  error();
  $("prompt").focus();
  $("prompt").setSelectionRange(value.length, value.length);
}
for (const button of $("choices").children) button.onclick = () => fillDraft(button.textContent);

const guide = $("guide");
const motionOff = matchMedia("(prefers-reduced-motion: reduce)");
const presets = $("presets");
const list = $("presetList");
let closing = false;

// Grow toward the thread. The bottom row stays under the same finger.
function positionGuide() {
  if (!guide.open) return;
  const rect = $("composer").getBoundingClientRect();
  const bottom = Math.max(rect.top - 8, Math.min(innerHeight - 16, 327));
  guide.style.left = Math.min(rect.left, innerWidth - guide.offsetWidth - 10) + "px";
  guide.style.bottom = innerHeight - bottom + "px";
  guide.style.maxHeight = bottom - 10 + "px";
}
new ResizeObserver(positionGuide).observe($("composer"));
window.addEventListener("resize", positionGuide);

function expandPresets(expand) {
  presets.setAttribute("aria-expanded", String(expand));
  if (!expand && list.contains(document.activeElement)) presets.focus();
  list.inert = !expand;
}
presets.onclick = () => expandPresets(list.inert);

const folded = {opacity:0, transform:"translateY(9px) scale(.975)"};
const resting = {opacity:1, transform:"none"};
$("help").onclick = () => {
  panel();
  const value = $("prompt").value.trim();
  for (const option of list.querySelectorAll("button")) {
    option.setAttribute("aria-pressed", String(option.dataset.value === value));
  }
  $("help").setAttribute("aria-expanded","true");
  guide.showModal();
  positionGuide();
  presets.focus({preventScroll:true});
  if (!motionOff.matches) guide.animate([folded, resting], {
    duration:180, easing:"cubic-bezier(.18,.8,.25,1)"
  });
};

async function closeGuide(value) {
  if (!guide.open || closing) return;
  closing = true;
  const style = getComputedStyle(guide);
  const from = {opacity:style.opacity, transform:style.transform};
  for (const animation of guide.getAnimations()) animation.cancel();
  if (!motionOff.matches) {
    const exit = guide.animate([from, folded], {duration:135, easing:"ease-in"});
    await exit.finished.catch(() => {}); // A motion preference change finishes immediately.
  }
  guide.close();
  expandPresets(false);
  $("help").setAttribute("aria-expanded","false");
  closing = false;
  if (value) fillDraft(value);
  else $("help").focus({preventScroll:true});
}
motionOff.onchange = () => {
  if (motionOff.matches) for (const animation of guide.getAnimations()) animation.finish();
};
$("closeGuide").onclick = () => closeGuide();
guide.oncancel = event => {
  event.preventDefault();
  if (!list.inert) expandPresets(false);
  else closeGuide();
};
guide.onclick = event => {
  if (event.target !== guide) return;
  const {left, right, top, bottom} = guide.getBoundingClientRect();
  if (event.clientX < left || event.clientX > right || event.clientY < top || event.clientY > bottom) closeGuide();
};

for (const choice of $("choices").children) {
  const option = document.createElement("button");
  const value = choice.textContent;
  option.dataset.value = value;
  option.textContent = value;
  const detail = document.createElement("span");
  detail.textContent = (parseInt(value, 10)*1000).toLocaleString() + " ms";
  const check = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const icon = document.createElementNS(check.namespaceURI,"use");
  icon.setAttribute("href","#check");
  check.append(icon);
  option.append(detail,check);
  option.onclick = () => {
    if (closing) return;
    for (const other of list.querySelectorAll("button")) other.setAttribute("aria-pressed",String(option === other));
    closeGuide(value);
  };
  list.firstElementChild.append(option);
}
guide.onkeydown = event => {
  if (event.key === "Tab") {
    const last = list.inert ? presets : list.querySelector("button:last-child");
    if (event.shiftKey && event.target === $("closeGuide")) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && event.target === last) {
      event.preventDefault();
      $("closeGuide").focus();
    }
  }
  if (!["ArrowDown","ArrowUp","Home","End"].includes(event.key)) return;
  event.preventDefault();
  expandPresets(true);
  const buttons = [...list.querySelectorAll("button")];
  const index = buttons.indexOf(event.target);
  const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length-1 :
    event.key === "ArrowDown" ? (index+1)%buttons.length : (index<=0 ? buttons.length-1 : index-1);
  buttons[next].focus({preventScroll:true});
};
$("search").oninput = () => {
  $("runs").hidden = false;
  $("folder").setAttribute("aria-expanded",true);
  renderList();
};
$("folder").onclick = () => {
  $("runs").hidden = !$("runs").hidden;
  $("folder").setAttribute("aria-expanded",!$("runs").hidden);
};
$("patch").onclick = () => {
  $("diff").hidden = !$("diff").hidden;
  $("patch").setAttribute("aria-expanded",!$("diff").hidden);
};
$("toggle").onclick = () => sidebar(!$("sidebar").offsetWidth);
$("shade").onclick = () => sidebar(false);
narrow.onchange = () => sidebar(!narrow.matches);
$("history").onclick = () => panel("activity");
$("options").onclick = () => panel("settings");
$("maximize").onclick = () => bridge({action:"maximize"});
$("quit").onclick = () => bridge({action:"close"});
document.querySelectorAll(".dismiss").forEach(button => button.onclick = () => {
  panel();
  $(button.closest("#settings") ? "options" : "history").focus();
});
document.addEventListener("pointerdown", e => {
  if (!e.target.closest(".popover,#history,#options,#help")) panel();
});
function theme(name) {
  document.documentElement.dataset.theme = name;
  window.paintTheme(name, saveTheme);
}
async function saveTheme(name) {
  theme(name);
  try { await bridge({action:"appearance",theme:name}); }
  catch { error("Could not save this theme for next time."); }
};
document.addEventListener("keydown", e => {
  if (guide.open) return;
  if (e.key === "Escape") {
    if (!$("settings").hidden) {
      panel();
      $("options").focus();
      return;
    }
    panel();
    if (narrow.matches) sidebar(false);
    if (!selected && latest) select(latest.id);
  }
  if (!e.ctrlKey || e.altKey || e.shiftKey) return;
  const actions = { n:"newRun",b:"toggle",i:"history",q:"quit",",":"options" };
  if (e.key === "k") {
    sidebar(true);
    $("search").focus();
    $("search").select();
  } else if (Object.hasOwn(actions,e.key)) $(actions[e.key]).click();
  else return;
  e.preventDefault();
});
theme(document.documentElement.dataset.theme || "mono");
sidebar(!narrow.matches);
async function start() {
  await sync();
  setInterval(() => {countdown(); sync();}, 750);
}
start();
