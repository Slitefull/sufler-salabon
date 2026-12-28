const { invoke, Channel } = window.__TAURI__.core;
const byId = (id) => document.getElementById(id);

let view;
let learning = false;

function element(tag, className, ...children) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.append(...children);
  return node;
}

function plural(count, one, few, many) {
  const form = new Intl.PluralRules("uk").select(count);
  return `${count.toLocaleString("uk")} ${{ one, few }[form] ?? many}`;
}

const compact = new Intl.NumberFormat("uk", { notation: "compact", maximumFractionDigits: 0 });

function size(chars) {
  if (chars < 1000) return plural(chars, "символ", "символи", "символів");
  return `${compact.format(chars)} символів`;
}

const answersCount = (count) => plural(count, "відповідь", "відповіді", "відповідей");

/* Messages */

const toast = byId("toast");

function complain(error) {
  toast.querySelector("p").textContent = String(error);
  toast.hidden = false;
  // The content moves down, so that the message doesn't cover it.
  document.body.style.setProperty("--toast", `${toast.offsetHeight + 12}px`);
}

function hideToast() {
  toast.hidden = true;
  document.body.style.removeProperty("--toast");
}

toast.querySelector("button").onclick = hideToast;

/** Runs a command that returns the new view, and shows it or the error. */
async function change(command, args, options) {
  hideToast();
  try {
    view = await invoke(command, args, options);
    render();
    return true;
  } catch (error) {
    complain(error);
    return false;
  }
}

/* Screens */

function open(id) {
  for (const screen of document.querySelectorAll(".screen")) screen.hidden = screen.id !== id;
  hideToast();
  byId(id).querySelector("h1").focus();
}

for (const button of document.querySelectorAll("[data-open]")) {
  button.onclick = () => open(button.dataset.open);
}

function render() {
  const files = view.files.length;
  const filesCount = plural(files, "файл", "файли", "файлів");
  const answers = view.answers?.length;
  const missing = [!view.claude_key && "Claude", !view.soniox_key && "Soniox"].filter(Boolean);

  // The start menu always offers the next step.
  let state, action, next;
  if (!files) {
    [state, action] = ["Додай лекції або перелік питань, і суфлер підготує відповіді.", "Додати матеріал"];
    next = () => open("material");
  } else if (learning) {
    [state, action] = ["Суфлер зараз вчиться.", "Показати, як іде навчання"];
    next = () => open("material");
  } else if (missing.length) {
    [state, action] = [`Ще потрібен ключ ${missing.join(" і ")}.`, missing.length > 1 ? "Додати ключі" : "Додати ключ"];
    next = () => open("settings");
  } else if (!answers) {
    [state, action] = ["Файли є. Залишилося навчити на них суфлера.", "Навчити суфлера"];
    next = () => {
      open("material");
      learn();
    };
  } else {
    [state, action] = ["Усе готово до дзвінка.", "Почати діалог"];
    next = startCall;
  }
  byId("home-state").textContent = state;
  byId("home-action").textContent = action;
  byId("home-action").onclick = next;

  byId("menu-material").textContent = answers ? answersCount(answers) : files ? filesCount : "Порожньо";
  const language = view.language === "ukrainian" ? "Українська" : "Російська";
  byId("menu-settings").textContent = [language, "Немає ключа", "Немає ключів"][missing.length];

  renderMaterial();

  for (const form of document.querySelectorAll(".key")) {
    const saved = view[`${form.dataset.service}_key`];
    form.querySelector(".saved").hidden = !saved;
    form.querySelector("input").placeholder = saved ? "Встав новий, щоб замінити" : "Встав ключ";
  }
  document.querySelector(`[name="language"][value="${view.language}"]`).checked = true;
}

const hiddenSwitch = byId("hidden");

function renderHidden() {
  byId("menu-hidden").textContent = hiddenSwitch.checked ? "" : "Видно";
}

hiddenSwitch.onchange = async () => {
  try {
    await invoke("set_hidden", { hidden: hiddenSwitch.checked });
  } catch (error) {
    hiddenSwitch.checked = !hiddenSwitch.checked;
    complain(error);
  }
  renderHidden();
};

/* Material */

const drop = byId("drop");
const fileInput = byId("file");
const learnButton = byId("learn");
const learnState = byId("learn-state");

function renderMaterial() {
  byId("material").classList.toggle("has-files", view.files.length > 0);
  byId("drop-title").textContent = view.files.length
    ? "Додати ще файл"
    : "Перетягни файл або вибери";
  fileInput.disabled = learning;

  byId("files").replaceChildren(
    ...view.files.map(({ name, chars }) => {
      const remove = element("button", "icon");
      remove.type = "button";
      remove.disabled = learning;
      remove.setAttribute("aria-label", `Прибрати ${name}`);
      remove.innerHTML = '<svg><use href="#i-close" /></svg>';
      remove.onclick = () => change("remove_file", { name });
      const title = element("strong", "", name);
      title.title = name;
      return element("li", "", element("div", "", title, element("small", "", size(chars))), remove);
    }),
  );

  const answers = view.answers ?? [];
  byId("learned").hidden = !answers.length;
  byId("learned-title").textContent = `Суфлер підготував ${answersCount(answers.length)}`;
  byId("answers").replaceChildren(
    ...answers.map(({ question, text }) =>
      element("details", "", element("summary", "", question), answerNode(text)),
    ),
  );

  byId("learn-bar").hidden = !view.files.length;
  learnState.hidden = !learning;
  learnButton.textContent = learning ? "Зупинити" : answers.length ? "Навчити ще раз" : "Навчити суфлера";
  learnButton.className = learning || answers.length ? "glass" : "primary";
}

async function addFiles(files) {
  for (const file of files) {
    const headers = { "file-name": encodeURIComponent(file.name) };
    const added = await change("add_file", new Uint8Array(await file.arrayBuffer()), { headers });
    if (!added) return;
  }
}

fileInput.onchange = async () => {
  await addFiles([...fileInput.files]);
  fileInput.value = "";
};

// A file dropped past the target would otherwise replace the whole page.
addEventListener("dragover", (event) => {
  event.preventDefault();
  drop.classList.toggle("over", !learning && drop.contains(event.target));
});
addEventListener("dragleave", () => drop.classList.remove("over"));
addEventListener("drop", (event) => {
  event.preventDefault();
  drop.classList.remove("over");
  if (!learning && !byId("material").hidden) addFiles([...event.dataTransfer.files]);
});

async function learn() {
  if (!view.claude_key) {
    open("settings");
    complain("Щоб навчити суфлера, додай ключ Claude.");
    return;
  }
  const progress = new Channel();
  progress.onmessage = (count) => {
    learnState.textContent = `Готово відповідей: ${count}`;
  };
  learnState.textContent = "Читаю матеріал, це може тривати кілька хвилин";
  learning = true;
  render();
  await change("learn", { progress });
  learning = false;
  render();
}

learnButton.onclick = () => (learning ? invoke("stop_learning") : learn());

/* Keys and language */

for (const form of document.querySelectorAll(".key")) {
  const input = form.querySelector("input");
  const button = form.querySelector("button");
  const error = form.querySelector(".error");
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (!input.value.trim()) return;
    error.hidden = true;
    button.disabled = true;
    button.textContent = "Перевіряю";
    try {
      view = await invoke("save_key", { service: form.dataset.service, key: input.value });
      input.value = "";
      hideToast();
      render();
    } catch (reason) {
      error.textContent = reason;
      error.hidden = false;
    }
    button.disabled = false;
    button.textContent = "Зберегти";
  };
}

for (const input of document.querySelectorAll('[name="language"]')) {
  input.onchange = () => change("set_language", { language: input.value });
}

/* Answers: an opening line, "- " points and an "@ " source */

function answerNode(text) {
  const node = element("div", "answer");
  const points = element("ul");
  for (const line of text.split("\n").map((line) => line.trim())) {
    if (line.startsWith("@")) {
      const source = line.slice(1).trim();
      if (!source) continue;
      node.append(element("small", "source", source));
    } else if (line.startsWith("-")) {
      if (!points.parentNode) node.append(points);
      points.append(element("li", "", line.slice(1).trim()));
    } else if (line) {
      node.append(element("p", "opening", line));
    }
  }
  return node;
}

/* Live dialogue */

const live = byId("live");
const dialogue = byId("dialogue");
const liveAction = byId("live-action");
const liveEmpty = byId("live-empty");
const bars = [...byId("meter").children];
const SILENCE_HINT_AFTER = 10_000;
const WAITING = "Чекаю, що скаже співрозмовник";

/** The running call. Events of any other call are ignored. */
let call = null;

function setState(text) {
  byId("live-state").textContent = text;
}

/** The tone is "busy", "bad" or nothing, and colours the label. */
function setHearing(label, text = "", tone = "") {
  byId("hearing").dataset.tone = tone;
  byId("hearing-label").textContent = label;
  byId("hearing-text").textContent = text;
}

function showLevel(value) {
  // Speech is mostly quiet, so the scale is stretched at the low end.
  const height = Math.sqrt(value);
  bars.forEach((bar, index) => {
    const share = 1 - Math.abs(index - 2) * 0.24;
    bar.style.transform = `scaleY(${Math.max(0.14, height * share)})`;
  });
}

async function startCall() {
  open("live");
  const current = { turns: new Map(), newest: -1, started: null, heardSound: false };
  call = current;
  live.classList.add("running");
  byId("live-back").hidden = true;
  liveAction.textContent = "Завершити";
  liveAction.disabled = false;
  byId("live-time").textContent = "";
  liveEmpty.textContent = "Тут будуть питання співрозмовника і відповіді на них.";
  dialogue.replaceChildren(liveEmpty);
  setState("З'єднуюся");
  setHearing("");

  current.timer = setInterval(() => showTime(current), 500);
  const events = new Channel();
  events.onmessage = (event) => {
    if (call === current) handle[event.type](event);
  };
  try {
    await invoke("start_call", { events });
  } catch (error) {
    if (call === current) endCall(error);
  }
}

function showTime({ started, heardSound }) {
  if (!started) return;
  const elapsed = Date.now() - started;
  const seconds = Math.floor(elapsed / 1000);
  byId("live-time").textContent =
    `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  if (!heardSound && elapsed > SILENCE_HINT_AFTER) {
    liveEmpty.textContent =
      "Звуку дзвінка ще не чути. Перевір, чи він іде через цей комп'ютер і чи має Суфлер доступ до системного звуку.";
  }
}

function endCall(reason) {
  clearInterval(call.timer);
  call = null;
  live.classList.remove("running");
  byId("live-back").hidden = false;
  liveAction.textContent = "Ще раз";
  // A double click on "Завершити" would otherwise start a new call and clear the answers.
  liveAction.disabled = true;
  setTimeout(() => (liveAction.disabled = false), 1000);
  setState(reason ? "Зупинено" : "Завершено");
  showLevel(0);
  if (liveEmpty.isConnected) liveEmpty.textContent = "";
  if (reason) complain(reason);
}

liveAction.onclick = () => {
  if (!call) return startCall();
  invoke("stop_call");
  endCall();
};

/** Makes a change that can move the answer being read, and keeps that answer in its place. */
function holdStill(change) {
  const current = dialogue.querySelector(".current");
  const top = current?.offsetTop;
  change();
  if (current) dialogue.scrollTop += current.offsetTop - top;
}

/** Puts an answer into its turn. The first words bring the turn to the top. */
function showAnswer(id, text) {
  const turn = call.turns.get(id);
  const shown = turn.querySelector(".answer");
  holdStill(() => {
    shown?.remove();
    turn.append(answerNode(text));
  });
  // An answer that took longer than the next one stays where it is.
  if (shown || id < call.newest) return;
  call.newest = id;
  dialogue.querySelector(".current")?.classList.remove("current");
  turn.classList.add("current");
  turn.scrollIntoView();
  settle(id);
}

/** Clears "thinking" unless something newer has been heard since. */
function settle(id, message = WAITING, tone = "") {
  if (call.thinking === id) {
    call.thinking = null;
    setHearing(message, "", tone);
  }
}

const handle = {
  listening() {
    call.started ??= Date.now();
    showTime(call);
    setState("Слухаю");
    setHearing(WAITING);
  },
  level({ value }) {
    if (value > 0.001) call.heardSound = true;
    showLevel(value);
  },
  heard({ id, text, done }) {
    if (!done) {
      call.thinking = null;
      setHearing("Чую", text);
      return;
    }
    liveEmpty.remove();
    const turn = element("article", "turn", element("p", "question", text));
    call.turns.set(id, turn);
    dialogue.append(turn);
    call.thinking = id;
    setHearing("Думаю", text, "busy");
  },
  answer({ id, text }) {
    showAnswer(id, text);
  },
  noAnswer({ id }) {
    settle(id);
  },
  answerFailed({ id, reason }) {
    // The last good answer stays on screen, because it may still be being read.
    holdStill(() => call.turns.get(id).append(element("p", "failed", reason)));
    settle(id, reason, "bad");
  },
  reconnecting() {
    setState("З'єднуюся");
    setHearing("Зв'язок перервався, відновлюю", "", "bad");
    showLevel(0);
  },
  stopped({ reason }) {
    endCall(reason);
  },
};

renderHidden();
await change("view");
