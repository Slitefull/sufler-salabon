const { invoke, Channel } = window.__TAURI__.core;
const byId = (id) => document.getElementById(id);

let view;
let learning = false;
/** Files are being read. Until all are in, there is nothing complete to learn from. */
let adding = false;

// macOS draws the window's buttons over the page.
document.documentElement.classList.toggle("mac", navigator.userAgent.includes("Mac"));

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

/** Keeps the second click of a double click from stopping what the first one has started. */
function rest(button) {
  button.disabled = true;
  setTimeout(() => (button.disabled = false), 1000);
}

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
    // Puts back a choice that wasn't saved.
    if (view) render();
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
  if (adding) {
    [state, action] = ["Суфлер читає файли.", "Показати файли"];
    next = () => open("material");
  } else if (!files) {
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
    [state, action] = [`Усе готово до дзвінка.${inOldLanguage()}`, "Почати діалог"];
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

/** Prepared answers in another language aren't used on a call, and new ones take longer. */
function inOldLanguage() {
  if (!view.answers || view.answers_language === view.language) return "";
  return view.language === "ukrainian"
    ? " Готові відповіді ще російською. Навчи ще раз, щоб були українською."
    : " Готові відповіді ще українською. Навчи ще раз, щоб були російською.";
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
  if (!adding) {
    byId("drop-title").textContent = view.files.length
      ? "Додати ще файл"
      : "Перетягни файл або вибери";
  }
  fileInput.disabled = learning || adding;

  byId("files").replaceChildren(
    ...view.files.map(({ name, chars, pictures, unread, warning }) => {
      const remove = element("button", "icon");
      remove.type = "button";
      remove.disabled = learning || adding;
      remove.setAttribute("aria-label", `Прибрати ${name}`);
      remove.innerHTML = '<svg><use href="#i-close" /></svg>';
      remove.onclick = async () => {
        await change("remove_file", { name });
        fileInput.focus();
      };
      const title = element("strong", "", name);
      const facts = [
        size(chars),
        pictures && plural(pictures, "малюнок", "малюнки", "малюнків"),
        unread && `не вдалося прочитати: ${unread}`,
        warning,
      ];
      const details = element("small", "", facts.filter(Boolean).join(", "));
      return element("li", "", element("div", "", title, details), remove);
    }),
  );

  const answers = view.answers ?? [];
  byId("learned").hidden = !answers.length;
  byId("learned-title").textContent = `Суфлер підготував ${answersCount(answers.length)}`;
  byId("learned-note").textContent = inOldLanguage();
  byId("answers").replaceChildren(
    ...answers.map(({ question, text }) =>
      element("details", "", element("summary", "", question), answerNode(text)),
    ),
  );

  byId("learn-bar").hidden = !view.files.length;
  learnState.hidden = !learning;
  learnButton.textContent = learning ? "Зупинити" : answers.length ? "Навчити ще раз" : "Навчити суфлера";
  learnButton.className = learning || (answers.length && !inOldLanguage()) ? "glass" : "primary";
  learnButton.hidden = adding;
}

async function addFiles(files) {
  if (learning || adding) return;
  hideToast();
  adding = true;
  const messages = [];
  for (const file of files) {
    byId("drop-title").textContent = `Читаю «${file.name}»`;
    render();
    try {
      // macOS may take letters such as "й" apart, and then the name in a source wouldn't match.
      const name = file.name.normalize("NFC");
      const headers = { "file-name": encodeURIComponent(name) };
      const old = view.files.find((known) => known.name === name);
      const bytes = new Uint8Array(await file.arrayBuffer());
      view = await invoke("add_file", bytes, { headers });
      const added = view.files.find((known) => known.name === name);
      if (old && old.chars !== added?.chars) {
        messages.push(`«${name}» замінено, бо такий файл уже був.`);
      }
    } catch (error) {
      // A folder can't be read, and the reason would be in English.
      const reason = typeof error === "string" ? error : "Не вдалося прочитати. Папки не підходять.";
      messages.push(reason.includes(file.name) ? reason : `«${file.name}»: ${reason}`);
    }
  }
  adding = false;
  render();
  if (messages.length) complain(messages.join("\n"));
}

fileInput.onchange = async () => {
  await addFiles([...fileInput.files]);
  fileInput.value = "";
};

// A file dropped past the target would otherwise replace the whole page.
addEventListener("dragover", (event) => {
  event.preventDefault();
  drop.classList.toggle("over", !learning && !adding && drop.contains(event.target));
});
addEventListener("dragleave", () => drop.classList.remove("over"));
addEventListener("drop", (event) => {
  event.preventDefault();
  drop.classList.remove("over");
  if (!byId("material").hidden) addFiles([...event.dataTransfer.files]);
});

// A menu is a window of its own, which a screen share shows, and on macOS it can reload the page.
// In a field it is needed to paste a key.
addEventListener("contextmenu", (event) => {
  if (!event.target.closest("input")) event.preventDefault();
});

async function learn() {
  if (!view.claude_key) {
    open("settings");
    complain("Щоб навчити суфлера, додай ключ Claude.");
    return;
  }
  const progress = new Channel();
  const reading = "Читаю матеріал, це може тривати кілька хвилин";
  progress.onmessage = ({ type, count, done, total }) => {
    if (type === "answers") learnState.textContent = `Готово відповідей: ${count}`;
    else learnState.textContent = done < total ? `Дивлюся малюнки: ${done} з ${total}` : reading;
  };
  learnState.textContent = reading;
  learning = true;
  rest(learnButton);
  render();
  const learned = await change("learn", { progress });
  // The answers may be ready even if they couldn't be saved.
  if (!learned) view = await invoke("view");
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
  const lines = text.split("\n").map((line) => line.trim());
  for (const [index, line] of lines.entries()) {
    // Any other line like this belongs to the answer, such as one of code.
    if (line.startsWith("@") && index === lines.length - 1) {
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
const EMPTY = "Тут будуть питання співрозмовника і відповіді на них.";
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
  // Of a long phrase the newest words are the ones to see.
  const words = byId("hearing-text");
  words.textContent = text;
  words.scrollTop = words.scrollHeight;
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
  const current = { turns: new Map(), newest: -1, last: null, started: null, heardSound: false };
  call = current;
  live.classList.add("running");
  byId("live-back").hidden = true;
  liveAction.textContent = "Завершити";
  rest(liveAction);
  byId("live-time").textContent = "";
  liveEmpty.textContent = EMPTY;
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
  rest(liveAction);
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
  // Scrolled first, because the animation that begins with the class moves the turn.
  turn.scrollIntoView();
  turn.classList.add("current");
  settle(id);
}

/** Clears "thinking" unless something newer has been heard since. */
function settle(id) {
  if (call.thinking === id) {
    call.thinking = null;
    setHearing(WAITING);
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
    if (value > 0.001 && !call.heardSound) {
      call.heardSound = true;
      liveEmpty.textContent = EMPTY;
    }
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
    call.thinking = call.last = id;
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
    // The turn can be out of sight, so the footer says it too, even over a new phrase.
    if (id === call.last) {
      call.thinking = null;
      setHearing(reason, "", "bad");
    }
  },
  reconnecting() {
    interrupted("З'єднуюся", "Зв'язок перервався, відновлюю");
  },
  noSound({ reason }) {
    interrupted("Немає звуку", reason);
  },
  stopped({ reason }) {
    endCall(reason);
  },
};

/** An answer that arrives meanwhile doesn't mean that listening goes on. */
function interrupted(state, message) {
  call.thinking = null;
  setState(state);
  setHearing(message, "", "bad");
  showLevel(0);
}

// If the page was loaded again, what it had started may still be running, and the switch would show
// "on" whatever the window's state is.
await Promise.allSettled([invoke("stop_call"), invoke("stop_learning")]);
hiddenSwitch.checked = true;
await hiddenSwitch.onchange();
await change("view");
if (view?.problem) complain(view.problem);
