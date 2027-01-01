"use strict";
const $ = (id) => document.getElementById(id),
  val = (id) => $(id).value.trim();
let page = "sound",
  toastTimer,
  polling,
  busy = false,
  flow = 0,
  editing = false;
function note(text, bad = false) {
  clearTimeout(toastTimer);
  $("toast").textContent = text;
  $("toast").classList.toggle("bad", bad);
  $("toast").hidden = false;
  toastTimer = setTimeout(() => ($("toast").hidden = true), bad ? 6500 : 2800);
}
function lock() {
  clearSchedule();
  clearCosts();
  clearMic();
  clearInterval(polling);
  flow++;
  $("panel").hidden = $("out").hidden = true;
  $("lock").hidden = false;
  $("auth").hidden = true;
  document.querySelectorAll("input,textarea").forEach((e) => {
    if (e.type !== "range") e.value = "";
  });
  ["facts", "notes", "title", "artist", "paircode"].forEach(
    (id) => ($(id).textContent = ""),
  );
  $("deviceList").replaceChildren();
  ++outputRevision;
  $("receiver").replaceChildren(new Option("Капсула", ""));
  showOutput({ mode: "local", address: "" }, true);
  $("btSaved").replaceChildren();
  $("btNearby").replaceChildren();
  $("btState").textContent = "";
  $("brand").textContent = "Капсула Мини";
}
async function api(path, body = {}) {
  const res = await fetch("/api/" + path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    cache: "no-store",
  });
  if (res.status === 403) {
    lock();
    throw Error("Войдите по коду с колонки");
  }
  if (res.status === 413) throw Error("Слишком много данных");
  const v = await res.json();
  if (!res.ok) throw Error(v.error || "Ошибка запроса");
  return v;
}
const action = (name, args = {}) => api("action", { name, args });
async function run(button, fn) {
  if (button.disabled) return;
  button.disabled = true;
  try {
    await fn();
  } catch (e) {
    note(e.message, true);
  } finally {
    button.disabled = false;
  }
}
function click(id, fn) {
  $(id).onclick = () => run($(id), fn);
}
function form(id, fn) {
  $(id).onsubmit = (e) => {
    e.preventDefault();
    run(e.submitter || $(id).querySelector("button"), fn);
  };
}
const labels = {
  wake: "Активация",
  end: "Завершить разговор",
  up: "Громче",
  down: "Тише",
  pause: "Пауза",
  play: "Продолжить",
  next: "Следующий трек",
  previous: "Предыдущий трек",
};
const elem = (tag, text) => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
for (const [key, label] of Object.entries(labels)) {
  const el = elem("label", label),
    input = document.createElement("textarea");
  input.rows = key === "next" ? 3 : 2;
  input.id = "cmd_" + key;
  el.append(input);
  $("phrases").append(el);
}
async function load() {
  const v = await api("status");
  $("lock").hidden = true;
  $("panel").hidden = $("out").hidden = false;
  $("authbox").hidden = true;
  $("hasKey").textContent = v.key ? "Ключ задан" : "Нет ключа";
  $("hasMusic").textContent = v.music ? "Токен задан" : "Нет токена";
  for (const k of ["address", "login", "log"]) $(k).value = v[k];
  $("logging").checked = v.logging;
  $("clear").checked = false;
  $("password").disabled = false;
  $("password").placeholder = v.password ? "Пароль задан" : "Без пароля";
  $("sources").value = v.radio ?? "";
  $("sources").disabled = $("list").querySelector("button").disabled =
    v.radio === null;
  $("brand").textContent = $("name").value = v.profile.name;
  $("voice").value = v.profile.voice;
  $("recentContext").checked = v.profile.recent_context === true;
  for (const [key, items] of Object.entries(v.profile.phrases))
    $("cmd_" + key).value = items.join(", ");
  $("deviceList").replaceChildren();
  v.profile.devices.forEach(addDevice);
  show(page);
  clearInterval(polling);
  polling = setInterval(() => {
    if (!document.hidden) {
      if (page === "costs") loadCosts();
      else refresh();
    }
  }, 4000);
}
click("code", async () => {
  await api("code");
  $("auth").hidden = false;
  $("code").textContent = "Показать новый код";
  $("pin").focus();
});
form("auth", async () => {
  await api("login", { pin: val("pin") });
  $("pin").value = "";
  await load();
});
click("out", async () => {
  await api("logout");
  lock();
});
function show(id) {
  if (id !== "schedule") clearSchedule();
  if (id !== "assistant") stopMic();
  page = id;
  document.querySelectorAll("section").forEach((s) => (s.hidden = s.id !== id));
  document
    .querySelectorAll("nav button")
    .forEach((b) =>
      b.setAttribute("aria-pressed", String(b.dataset.page === id)),
    );
  if (id === "costs") {
    renderCosts();
    loadCosts();
  }
  if (id === "sound") loadOutputs();
  if (id === "bluetooth") bluetooth("status");
  if (id === "memory") memory().catch((e) => note(e.message, true));
  refresh();
}
document
  .querySelectorAll("nav button")
  .forEach((b) => (b.onclick = () => show(b.dataset.page)));
async function refresh() {
  if ($("panel").hidden) return;
  if (page === "schedule") return loadSchedule();
  if (busy) return;
  busy = true;
  try {
    if (page === "costs") return;
    if (page !== "sound") {
      await api("ping");
      return;
    }
    const revision = outputRevision;
    const v = await action("state");
    if ($("panel").hidden) return;
    if (v.output && revision === outputRevision && !outputBusy) showOutput(v.output);
    $("source").textContent =
      { wave: "Моя волна", radio: "Радио", bluetooth: "Bluetooth" }[v.source] ||
      "Плеер";
    $("playstate").textContent =
      {
        playing: "Играет",
        paused: "На паузе",
        buffering: "Загрузка",
        idle: "Остановлен",
      }[v.status] || "Недоступен";
    $("title").textContent =
      v.title ||
      v.display_title ||
      v.station ||
      (v.status === "idle" ? "Выберите источник" : $("source").textContent);
    $("artist").textContent = [
      v.artist,
      v.station !== $("title").textContent ? v.station : "",
    ]
      .filter(Boolean)
      .join(" · ");
    const playing = ["playing", "buffering"].includes(v.status);
    $("sound").classList.toggle("active", playing);
    $("toggle").dataset.action = playing ? "pause" : "resume";
    $("toggle").setAttribute("aria-label", playing ? "Пауза" : "Продолжить");
    $("icon").setAttribute(
      "d",
      playing ? "M5 4h5v16H5zm9 0h5v16h-5z" : "M6 3v18l15-9z",
    );
    if (!editing && v.volume != null) {
      $("vol").value = v.volume;
      $("percent").textContent = v.volume + "%";
    }
  } catch (e) {
    note(e.message, true);
  } finally {
    busy = false;
  }
}
function control(button, name, args) {
  run(button, async () => {
    await action(name, args);
    setTimeout(refresh, 350);
  });
}
document
  .querySelectorAll("[data-action]")
  .forEach(
    (b) =>
      (b.onclick = () =>
        control(b, "control_player", { action: b.dataset.action })),
  );
$("wave").onclick = () => control($("wave"), "play_my_wave", {});
$("radio").onclick = () =>
  control($("radio"), "play_radio", { query: "", favorites: false });
form("tune", async () => {
  await action("play_radio", { query: val("station"), favorites: false });
  refresh();
});
$("vol").oninput = () => {
  editing = true;
  $("percent").textContent = val("vol") + "%";
};
$("vol").onchange = async () => {
  try {
    await action("set_volume", { percent: Number(val("vol")) });
  } catch (e) {
    note(e.message, true);
  } finally {
    editing = false;
    refresh();
  }
};
let currentOutput = { mode: "local", address: "" };
let outputDirty = false, outputBusy = false, outputRevision = 0;
function outputChoice() {
  const address = val("receiver");
  return { address, mode: address.startsWith("cast:") ? "music" : address ? val("outputMode") : "local" };
}
function updateOutput() {
  const { mode, address } = outputChoice();
  outputDirty = address !== currentOutput.address || mode !== currentOutput.mode;
  const cast = address.startsWith("cast:");
  $("outputModes").hidden = !address || cast;
  $("outputHint").textContent = cast
    ? "Google Cast передаёт только музыку. Возможна задержка в несколько секунд. Ползунок меняет громкость потока."
    : {
    local: $("receiver").options.length === 1
      ? "Включите Google Cast в той же сети и нажмите «Обновить» или создайте пару по Bluetooth."
      : "Весь звук на встроенном динамике.",
    music: "Голос ассистента останется на Капсуле.",
    all: "Музыка и голос ассистента будут звучать на выбранном устройстве.",
    both: "Капсула и Bluetooth будут звучать одновременно. Возможна задержка.",
  }[mode];
  $("applyOutput").disabled = outputBusy || !outputDirty;
}
function showOutput(output, reset = false) {
  currentOutput = output;
  const { address, mode } = output;
  const device = Array.from($("receiver").options).find((o) => o.value === address);
  $("outputStatus").textContent = "Сейчас — " + (device?.textContent || address) +
    { local: "", music: " · только музыка", all: " · весь звук", both: " + Капсула" }[mode];
  if (reset || !outputDirty) {
    $("receiver").value = device ? address : "";
    $("outputMode").value = mode === "local" ? "music" : mode;
  }
  updateOutput();
}
async function loadOutputs() {
  if (outputBusy) return;
  const revision = ++outputRevision;
  try {
    const { devices, output } = await api("bluetooth", { command: "outputs" });
    if (revision !== outputRevision || $("panel").hidden) return;
    const select = $("receiver");
    select.replaceChildren(new Option("Капсула", ""));
    for (const d of devices) {
      const duplicate = devices.some((v) => v !== d && v.name === d.name);
      const label = d.type === "cast" ? [d.name, d.model, "Google Cast"].filter(Boolean).join(" · ") : d.name;
      select.add(new Option(duplicate ? label + " · " + d.address : label, d.address));
    }
    showOutput(output, true);
  } catch (e) {
    if (revision === outputRevision) note(e.message, true);
  }
}
$("refreshOutputs").onclick = async () => {
  $("refreshOutputs").disabled = true;
  try { await loadOutputs(); } finally { $("refreshOutputs").disabled = false; }
};
$("openBluetooth").onclick = () => show("bluetooth");
$("receiver").onchange = $("outputMode").onchange = updateOutput;
$("applyOutput").onclick = async () => {
  if (outputBusy || !outputDirty) return;
  ++outputRevision;
  outputBusy = true;
  $("receiver").disabled = $("outputMode").disabled = $("applyOutput").disabled = true;
  $("applyOutput").textContent = "Переключаем…";
  try {
    const output = await api("bluetooth", { command: "output", ...outputChoice() });
    if (!$("panel").hidden) showOutput(output, true);
  } catch (e) {
    note(e.message, true);
  } finally {
    outputBusy = false;
    ++outputRevision;
    $("receiver").disabled = $("outputMode").disabled = false;
    $("applyOutput").textContent = "Переключить";
    refresh();
    updateOutput();
  }
};
let btBusy = false;
function renderBluetooth(state) {
  const { enabled, discoverable, devices, name } = state;
  $("btPower").textContent = enabled ? "Выключить" : "Включить";
  $("btPower").onclick = () => bluetooth("power", { enabled: !enabled });
  $("btPower").disabled = false;
  $("btScan").disabled = !enabled;
  $("btVisible").hidden = !enabled || discoverable;
  $("btDiscovery").hidden = !enabled;
  $("btState").textContent = !enabled
    ? "Bluetooth выключен"
    : discoverable
      ? "Колонка видна для сопряжения под именем «" + name + "»"
      : "Bluetooth включён. Колонка скрыта для новых устройств.";
  const saved = $("btSaved"), nearby = $("btNearby");
  saved.replaceChildren();
  nearby.replaceChildren();
  for (const device of devices) {
    const { name, address, paired, connected } = device;
    if (!paired && !enabled) continue;
    const item = elem("div", "");
    item.className = "item";
    const status = connected ? "Подключено" : paired ? "Не подключено" : "Без пары";
    item.append(elem("strong", name), elem("p", address + " · " + status));
    function button(label, command) {
      const b = elem("button", label);
      b.onclick = () => {
        if (command === "remove" &&
          !confirm("Удалить пару с «" + name + "» (" + address + ")?")) return;
        bluetooth(command, { address });
      };
      item.append(b);
    }
    if (paired) {
      if (enabled) {
        if (connected) button("Отключить", "disconnect");
        else button("Подключить", "link");
      }
      button("Удалить", "remove");
    } else button("Создать пару", "pair");
    (paired ? saved : nearby).append(item);
  }
  if (!saved.children.length) saved.append(elem("p", "Сохранённых устройств нет"));
  if (!nearby.children.length) nearby.append(elem("p", "Новых устройств нет"));
}
async function bluetooth(command, args = {}) {
  if (btBusy) return;
  btBusy = true;
  const buttons = $("bluetooth").querySelectorAll("button:not(:disabled)");
  buttons.forEach((b) => (b.disabled = true));
  $("btState").textContent = {
    discover: "Ищем устройства поблизости… Около 7 секунд.",
    pair: "Создаём пару… Подтвердите запрос на другом устройстве.",
    status: "Обновляем список…",
  }[command] || "Выполняем команду…";
  try {
    const state = await api("bluetooth", { command, ...args });
    if ($("panel").hidden) return;
    renderBluetooth(state);
    if (command === "pair") note("Пара создана");
    if (command === "remove") note("Пара удалена");
  } catch (e) {
    buttons.forEach((b) => (b.disabled = false));
    $("btState").textContent = e.message;
    note(e.message, true);
  } finally {
    $("btRefresh").disabled = false;
    $("btVisible").disabled = false;
    btBusy = false;
  }
}
$("btRefresh").onclick = () => bluetooth("status");
$("btScan").onclick = () => bluetooth("discover");
$("btVisible").onclick = () => bluetooth("power", { enabled: true });
function variants(text) {
  return text.split(/[,\n]/).map((v) => v.trim()).filter(Boolean);
}
function addDevice(device) {
  const card = $("deviceTemplate").content.firstElementChild.cloneNode(true);
  const list = card.querySelector(".actions");
  function addAction(item) {
    const row = $("actionTemplate").content.firstElementChild.cloneNode(true);
    row.dataset.id = item?.id ?? crypto.randomUUID();
    row.querySelector(".actionName").value = item?.name ?? "";
    row.querySelector(".variants").value = item?.phrases.join(", ") ?? "";
    row.querySelector(".url").value = item?.url ?? "";
    const method = row.querySelector(".method"), body = row.querySelector(".body");
    body.value = item?.body ?? "";
    method.value = item?.method ?? "GET";
    method.onchange = () => (body.parentElement.hidden = method.value === "GET");
    method.onchange();
    row.querySelector(".remove").onclick = () => {
      if (list.children.length === 1) return note("Оставьте хотя бы одно действие", true);
      row.remove();
    };
    list.append(row);
    if (!item) row.querySelector(".actionName").focus();
  }
  card.querySelector(".deviceName").value = device?.name ?? "";
  card.querySelector(".kind").value = device?.type ?? "";
  card.querySelector(".remove").onclick = () => card.remove();
  card.querySelector(".addAction").onclick = () => addAction();
  $("deviceList").append(card);
  if (device) device.actions.forEach(addAction);
  else {
    addAction();
    card.querySelector(".deviceName").focus();
  }
}
$("addDevice").onclick = () => addDevice();
form("deviceForm", async () => {
  const devices = Array.from($("deviceList").children, (card) => ({
    name: card.querySelector(".deviceName").value.trim(),
    type: card.querySelector(".kind").value.trim(),
    actions: Array.from(card.querySelectorAll(".deviceAction"), (row) => {
      const field = (key) => row.querySelector("." + key).value.trim();
      const method = field("method");
      return {
        id: row.dataset.id,
        name: field("actionName"),
        phrases: variants(field("variants")),
        method,
        url: field("url"),
        body: method === "GET" ? "" : field("body"),
      };
    }),
  }));
  await api("devices", { devices });
  note("Устройства сохранены");
});
form("profile", async () => {
  const phrases = {};
  for (const key in labels)
    phrases[key] = variants(val("cmd_" + key));
  await api("profile", {
    name: val("name"),
    voice: val("voice"),
    recent_context: $("recentContext").checked,
    phrases,
  });
  $("brand").textContent = val("name");
  note("Настройки ассистента сохранены");
});
form("gpt", async () => {
  await api("key", { key: val("key") });
  $("key").value = "";
  $("hasKey").textContent = "Ключ задан";
  note("Ключ сохранён");
});
$("clear").onchange = () => {
  $("password").disabled = $("clear").checked;
  if ($("clear").checked) $("password").value = "";
};
form("proxy", async () => {
  await api("proxy", {
    address: val("address"),
    login: val("login"),
    password: $("password").value,
    clear: $("clear").checked,
  });
  $("password").value = "";
  $("password").placeholder = (await api("status")).password
    ? "Пароль задан"
    : "Без пароля";
  note("Прокси сохранён");
});
form("list", async () => {
  await api("radio", { radio: $("sources").value });
  note("Каталог обновлён");
});
form("syslog", async () => {
  await api("log", { enabled: $("logging").checked, address: val("log") });
  note("Настройки журналов сохранены");
});
function paired() {
  flow++;
  $("authbox").hidden = true;
  $("hasMusic").textContent = "Токен задан";
  note("Токен Яндекс Музыки сохранён");
}
form("music", async () => {
  await api("music", { token: val("token") });
  $("token").value = "";
  paired();
});
click("pair", async () => {
  const id = ++flow;
  $("authbox").hidden = true;
  try {
    let v = await api("yandex");
    $("paircode").textContent = v.code;
    $("authbox").hidden = false;
    while (v.delay) {
      await new Promise((r) => setTimeout(r, v.delay * 1000));
      if (id !== flow) return;
      v = await api("poll");
    }
    if (v.ok) paired();
  } finally {
    if (id === flow) $("authbox").hidden = true;
  }
});
async function memory() {
  const v = await action("memory");
  if ($("panel").hidden) return;
  for (const kind of ["facts", "notes"]) {
    const box = $(kind),
      facts = kind === "facts",
      items = Object.entries(v[kind] || {});
    box.replaceChildren(
      elem(
        "h2",
        (facts ? "Факты" : "Заметки") +
          " · " +
          items.length +
          " / " +
          (facts ? 32 : 24),
      ),
    );
    if (!items.length)
      box.append(
        elem("p", v[kind] ? "Записей пока нет" : "Хранилище недоступно"),
      );
    for (const [k, x] of items) {
      const text = facts ? x : x.text,
        entry = elem("div", ""),
        edit = elem("button", "Изменить"),
        del = elem("button", "Удалить");
      entry.className = "item";
      entry.append(
        elem("small", facts ? k : k + " · " + x.updated),
        elem("p", text),
        edit,
        del,
      );
      box.append(entry);
      edit.onclick = () => {
        $("slot").value = k;
        $("content").value = text;
        $("kind").value = kind;
        $("formtitle").textContent = "Изменить запись";
        $("content").focus();
      };
      del.onclick = () => {
        if (confirm("Удалить запись «" + k + "»?"))
          run(del, async () => {
            await action(facts ? "forget" : "delete_note", { key: k });
            $("record").reset();
            await memory();
          });
      };
    }
  }
}
click("refresh", memory);
$("record").onreset = () => ($("formtitle").textContent = "Новая запись");
form("record", async () => {
  const key = val("slot"),
    text = val("content"),
    facts = val("kind") === "facts";
  await action(
    facts ? "remember" : "save_note",
    facts ? { key, fact: text } : { key, text },
  );
  $("record").reset();
  await memory();
  note("Запись сохранена");
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refresh();
});
window.addEventListener("pageshow", (e) => {
  if (e.persisted) location.reload();
});
load().catch((e) => {
  if (!e.message.startsWith("Войдите")) note(e.message, true);
});

// Speex PCM comes from the speaker. No access to the browser microphone.
let micRequest = null,
  micURL = null;
function stopMic() {
  micRequest?.abort();
  $("micAudio").pause();
}
function clearMic() {
  stopMic();
  micRequest = null;
  if (micURL) {
    URL.revokeObjectURL(micURL);
    micURL = null;
  }
  const audio = $("micAudio");
  audio.removeAttribute("src");
  audio.load();
  audio.hidden = $("micClear").hidden = true;
  $("micRecord").classList.remove("recording");
  $("micRecord").textContent = "Записать 10 с";
  $("micStatus").textContent = "Готово к записи";
  $("micLevel").textContent = "";
  drawMic([]);
}
function drawMic(levels) {
  const canvas = $("micWave"),
    ctx = canvas.getContext("2d");
  const center = canvas.height / 2,
    step = canvas.width / 200;
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  for (let i = 0; i < 200; i++) {
    const db = levels[i] ?? -60;
    const h = Math.max(2, ((db + 60) / 60) * (center - 5));
    ctx.fillStyle =
      i >= levels.length ? "#394454" : db > -3 ? "#ff9c98" : "#92f3cd";
    ctx.fillRect(i * step, center - h, step - 2, 2 * h);
  }
}
function micWav(pcm) {
  const header = new DataView(new ArrayBuffer(44));
  const tag = (i, s) =>
    [...s].forEach((c, j) => header.setUint8(i + j, c.charCodeAt(0)));
  tag(0, "RIFF");
  header.setUint32(4, 36 + pcm.length, true);
  tag(8, "WAVEfmt ");
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true);
  header.setUint16(22, 1, true);
  header.setUint32(24, 16000, true);
  header.setUint32(28, 32000, true);
  header.setUint16(32, 2, true);
  header.setUint16(34, 16, true);
  tag(36, "data");
  header.setUint32(40, pcm.length, true);
  return new Blob([header, pcm], { type: "audio/wav" });
}
async function recordMic() {
  if (micRequest) return stopMic();
  clearMic();
  const controller = (micRequest = new AbortController());
  const button = $("micRecord"),
    status = $("micStatus");
  button.classList.add("recording");
  button.textContent = "Остановить";
  status.textContent = "Подключение…";
  const bytes = new Uint8Array(320000),
    data = new DataView(bytes.buffer);
  const levels = [];
  let used = 0,
    processed = 0,
    energy = 0,
    failure = "";
  try {
    const res = await fetch("/api/microphone", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: "{}",
      signal: controller.signal,
      cache: "no-store",
    });
    if (res.status === 403) return lock();
    if (!res.ok) throw Error((await res.json()).error);
    const sherpa = res.headers.get("X-ASR-Engine") === "Sherpa";
    const reader = res.body.getReader();
    while (used < bytes.length) {
      const { value, done } = await reader.read();
      if (controller !== micRequest || done) break;
      bytes.set(value, used);
      used += value.length;
      // Mirror the active decoder, including Sherpa's soft knee at 75%.
      while (processed + 2 <= used) {
        let x = data.getInt16(processed, true) * 8;
        const d = Math.abs(x) - 24576;
        if (sherpa && d > 0) {
          x = Math.round(Math.sign(x) * (24576 + d / (1 + d / 8192)));
        }
        x = Math.max(-32768, Math.min(32767, x));
        data.setInt16(processed, x, true);
        energy += (x / 32768) ** 2;
        processed += 2;
        if (processed % 1600 === 0) {
          levels.push(10 * Math.log10(energy / 800));
          energy = 0;
        }
      }
      drawMic(levels);
      const db = levels.at(-1);
      $("micLevel").textContent = Number.isFinite(db)
        ? Math.round(db) + " dBFS"
        : "—";
      status.textContent =
        "Запись · " + (processed / 32000).toFixed(1) + " / 10 с";
    }
  } catch (e) {
    if (!controller.signal.aborted) failure = e.message || "Ошибка записи";
  } finally {
    if (controller === micRequest) {
      micRequest = null;
      button.classList.remove("recording");
      button.textContent = "Записать 10 с";
      $("micLevel").textContent = "";
      status.textContent = failure || "Запись остановлена";
      if (processed) {
        micURL = URL.createObjectURL(micWav(bytes.subarray(0, processed)));
        $("micAudio").src = micURL;
        $("micAudio").hidden = $("micClear").hidden = false;
        status.textContent =
          "Записано · " + (processed / 32000).toFixed(1) + " с";
        const peak = Math.max(...levels);
        if (Number.isFinite(peak))
          $("micLevel").textContent = "Макс. RMS " + Math.round(peak) + " dBFS";
        button.textContent = "Записать заново";
        if (failure) note(failure, true);
      }
    }
  }
}
$("micRecord").onclick = recordMic;
$("micClear").onclick = clearMic;
window.addEventListener("pagehide", clearMic);
document.addEventListener("visibilitychange", () => {
  if (document.hidden) stopMic();
});
drawMic([]);

// Day keys are local calendar days on the speaker, expressed as epoch days.
// Format as UTC to avoid shifting them again in the browser.
let costs, period = 7, selectedDay, costRequest = 0;
const plot = $("costPlot");
const usd = (x) => "$" + (x > 0 && x < 0.0001 ? x.toFixed(8) : x.toFixed(4));
const costDate = (day, month = "short") =>
  new Date(day * 86400000).toLocaleDateString("ru-RU", { timeZone: "UTC", day: month === "2-digit" ? "2-digit" : "numeric", month });
const costSum = (d) => d.voice + d.tokens + d.search;
const costTime = (seconds) => {
  const s = Math.round(seconds);
  return s < 60 ? s + " с" : Math.floor(s / 60) + " мин " + s % 60 + " с";
};
function clearCosts() {
  ++costRequest;
  costs = selectedDay = null;
  $("costReport").hidden = true;
  plot.onpointermove = plot.onpointerdown = plot.onkeydown = null;
  plot.replaceChildren();
  plot.removeAttribute("aria-valuetext");
  document.querySelectorAll("#costReport [id]:not(svg)").forEach(el => el.textContent = "");
  $("costMessage").hidden = false;
  $("costMessage").textContent = "Загрузка…";
}
async function loadCosts() {
  const revision = ++costRequest;
  try {
    const data = await api("costs");
    if (revision !== costRequest || $("panel").hidden) return;
    if (JSON.stringify(costs) === JSON.stringify(data)) return;
    if (costs?.today !== data.today) selectedDay = data.today;
    costs = data;
    renderCosts();
  } catch (e) {
    if (revision !== costRequest) return;
    clearCosts();
    $("costMessage").textContent = e.message;
  }
}
function renderCosts() {
  if (!costs || page !== "costs") return;
  const { today, days, zone } = costs;
  const first = today - period + 1;
  const empty = { voice: 0, tokens: 0, search: 0, seconds: 0, sessions: 0, partial: 0 };
  const rows = Array.from({ length: period }, (_, i) => days[first + i] || empty);
  const total = { ...empty };
  for (const d of rows) for (const key in total) total[key] += d[key];
  $("costReport").hidden = !total.sessions;
  $("costMessage").hidden = !!total.sessions;
  if (!total.sessions) {
    $("costMessage").textContent = "За этот период ещё нет завершённых сессий.";
    return;
  }
  $("costDates").textContent = costDate(first) + " — " + costDate(today) + " · " + zone;
  $("costTotal").textContent = usd(costSum(total));
  $("costToday").textContent = usd(costSum(rows.at(-1)));
  $("costVoice").textContent = usd(total.voice);
  $("costTokens").textContent = usd(total.tokens);
  $("costSearch").textContent = usd(total.search);
  $("costCount").textContent = "Сессий за период · " + total.sessions;
  $("costDuration").textContent = costTime(total.seconds);
  $("costWarning").hidden = !total.partial;
  $("costWarning").textContent = "Сессий с неполными данными — " + total.partial + ". Итог может быть занижен.";

  const width = plot.clientWidth, left = 54, base = 162, height = 144;
  const step = (width - left) / period;
  const max = Math.max(0.0001, ...rows.map(costSum));
  const unit = 10 ** Math.floor(Math.log10(max));
  const top = Math.ceil(max / unit * 2) * unit / 2;
  plot.replaceChildren();
  function draw(tag, attrs, text) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const key in attrs) node.setAttribute(key, attrs[key]);
    if (text) node.textContent = text;
    plot.append(node);
    return node;
  }
  for (let i = 0; i <= 3; i++) {
    const y = base - height * i / 3;
    draw("line", { x1: left, x2: width, y1: y, y2: y, stroke: "#384151" });
    const v = top * i / 3;
    draw("text", { x: left - 7, y: y + 4, "text-anchor": "end" },
      i ? "$" + Number(v.toPrecision(2)) : "$0");
  }
  const cursor = draw("rect", { y: 6, width: step, height: base - 6, rx: 5, fill: "#92f3cd18" });
  const labels = width >= 460 ? 7 : 4;
  const ticks = new Set(Array.from({length: labels}, (_, i) => Math.round(i * (period - 1) / (labels - 1))));
  const bar = Math.min(46, step * 0.74);
  rows.forEach((d, i) => {
    const x = left + step * (i + 0.5);
    let y = base;
    for (const [key, fill] of [["voice", "#92f3cd"], ["tokens", "#86adff"], ["search", "#d0a3ff"]]) {
      if (!d[key]) continue;
      const h = d[key] / top * height;
      y -= h;
      draw("rect", { x: x - bar / 2, y, width: bar, height: h, fill });
    }
    if (ticks.has(i)) draw("text", {
      x: Math.max(left + 9, Math.min(width - 18, x)), y: 182, "text-anchor": "middle",
    }, costDate(first + i, "2-digit"));
  });
  function select(index) {
    const i = Math.min(period - 1, Math.max(0, index));
    selectedDay = first + i;
    cursor.setAttribute("x", left + i * step);
    const d = rows[i];
    const label = costDate(selectedDay, "long") + " · " + usd(costSum(d));
    const detail = d.sessions ? "Сессий — " + d.sessions + " · " + costTime(d.seconds) +
      (d.partial ? " · Неполные данные" : "") : "Нет завершённых сессий";
    $("costDetail").replaceChildren(elem("strong", label), detail);
    plot.setAttribute("aria-valuemax", period);
    plot.setAttribute("aria-valuenow", i + 1);
    plot.setAttribute("aria-valuetext", label + " · " + detail);
  }
  select(selectedDay - first);
  plot.onpointerdown = plot.onpointermove = (e) => {
    const x = e.clientX - plot.getBoundingClientRect().left;
    if (x >= left) select(Math.floor((x - left) / step));
  };
  plot.onkeydown = (e) => {
    const delta = { ArrowLeft: -1, ArrowRight: 1, Home: -period, End: period }[e.key];
    if (delta) {
      e.preventDefault();
      select(selectedDay - first + delta);
    }
  };
}
document.querySelectorAll("#costRange button").forEach(button => {
  button.onclick = () => {
    period = Number(button.dataset.days);
    for (const b of $("costRange").children) b.setAttribute("aria-pressed", String(b === button));
    renderCosts();
  };
});
window.addEventListener("resize", renderCosts);

let scheduleRevision = 0,
  timerTick;
function clearSchedule() {
  ++scheduleRevision;
  clearInterval(timerTick);
  $("scheduleList").replaceChildren();
  $("scheduleZone").textContent = "";
  $("scheduleStatus").textContent = "Загрузка…";
  $("scheduleStatus").hidden = false;
}

function scheduledAction({ action, value, label }) {
  switch (action) {
    case "ring":
      return "Звуковой сигнал";
    case "say":
      return "Напомнить · " + value;
    case "ask":
      return "Подготовить и озвучить ответ · " + value;
    case "radio":
      return "Включить радио · " + value;
    case "play_my_wave":
      return "Включить Мою волну";
    case "set_light":
      return (
        label ||
        (value === "true" ? "Включить свет" : "Выключить свет") +
          " · Действие недоступно"
      );
    case "control_device":
      return label || "Действие недоступно · " + value;
    case "set_bluetooth":
      return (value === "true" ? "Включить" : "Выключить") + " Bluetooth";
    case "volume":
    case "set_volume":
      return "Установить громкость · " + value + "%";
    case "adjust_volume":
      return (
        "Изменить громкость · " +
        (Number(value) > 0 ? "+" : "") +
        value +
        " п. п."
      );
    case "control_player":
      return (
        {
          pause: "Поставить на паузу",
          resume: "Продолжить воспроизведение",
          next: "Следующий трек",
          previous: "Предыдущий трек",
          stop: "Остановить воспроизведение",
        }[value] || value
      );
    case "set_audio_output": {
      try {
        const { mode, device } = JSON.parse(value);
        if (mode === "local") return "Вернуть звук на Капсулу";
        const target = device || "Bluetooth";
        if (mode === "music") return "Музыка · " + target;
        if (mode === "both") return "Звук · Капсула и " + target;
        if (mode === "all") return "Весь звук · " + target;
      } catch {
        /* Older entries may not contain valid JSON. */
      }
      return "Переключить аудиовыход";
    }
    default:
      return [action, value].filter(Boolean).join(" · ");
  }
}

function scheduleDate(n) {
  return new Date(
    Date.UTC(Math.floor(n / 10000), (Math.floor(n / 100) % 100) - 1, n % 100),
  );
}
function repeatLabel(days) {
  const pattern = days.join("");
  if (pattern === "1234567") return "Каждый день";
  if (pattern === "12345") return "По будням";
  if (pattern === "67") return "По выходным";
  return days
    .map((n) => ["", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"][n])
    .join(", ");
}

function renderSchedule(data) {
  const { timer, timer_seconds, alarms, queued, today, timezone } = data;
  clearInterval(timerTick);
  const list = $("scheduleList");
  list.replaceChildren();
  $("scheduleZone").textContent = today ? timezone : "Часовой пояс не задан";
  if (data.ringing) {
    const banner = elem(
      "div",
      data.ringing_timer ? "Звонит таймер" : "Звонит будильник",
    );
    banner.className = "scheduleAlert";
    list.append(banner);
  }
  if (timer) {
    const card = elem("div", "");
    card.className = "card countdown";
    const clock = elem("strong", "");
    clock.setAttribute("role", "timer");
    const deadline = performance.now() + timer_seconds * 1000;
    function tick() {
      const left = Math.max(
        0,
        Math.ceil((deadline - performance.now()) / 1000),
      );
      clock.textContent = [
        Math.floor(left / 3600),
        Math.floor(left / 60) % 60,
        left % 60,
      ]
        .map((n) => String(n).padStart(2, "0"))
        .join(":");
      if (!left) clearInterval(timerTick);
    }
    timerTick = setInterval(tick, 1000);
    tick();
    card.append(
      elem("small", "Таймер"),
      clock,
      elem("div", scheduledAction(timer)),
    );
    list.append(card);
  }
  function group(title, items, when) {
    if (!items.length) return;
    const card = elem("div", "");
    card.className = "card scheduleGroup";
    card.append(elem("h3", title));
    for (const item of items) {
      const row = elem("div", "");
      row.className = "scheduleItem";
      const info = elem("div", "");
      const type =
        item.action === "ring"
          ? item.id === 0
            ? "Таймер"
            : "Будильник"
          : item.action === "say"
            ? "Напоминание"
            : item.action === "ask"
              ? "Запрос"
              : "Действие";
      info.append(
        elem("small", [when(item), type].filter(Boolean).join(" · ")),
        elem("div", item.action === "say" ? item.value : scheduledAction(item)),
      );
      if (item.time) row.append(elem("strong", item.time));
      row.append(info);
      card.append(row);
    }
    list.append(card);
  }
  group("Ожидают выполнения", queued, () => "");
  const byTime = (a, b) => a.time.localeCompare(b.time);
  const once = (alarms || []).filter((a) => a.date_yyyymmdd);
  const repeat = (alarms || []).filter((a) => !a.date_yyyymmdd);
  group(
    "Один раз",
    once.sort((a, b) => a.date_yyyymmdd - b.date_yyyymmdd || byTime(a, b)),
    (item) => {
      const day = scheduleDate(item.date_yyyymmdd);
      const diff = today ? (day - scheduleDate(today)) / 86400000 : null;
      const prefix = diff === 0 ? "Сегодня, " : diff === 1 ? "Завтра, " : "";
      return (
        prefix +
        day.toLocaleDateString("ru-RU", {
          day: "numeric",
          month: "long",
          timeZone: "UTC",
          year: prefix ? undefined : "numeric",
        })
      );
    },
  );
  group("С повтором", repeat.sort(byTime), (item) =>
    repeatLabel(item.weekdays),
  );
  const status = $("scheduleStatus");
  status.textContent = !alarms
    ? "Не удалось прочитать будильники и напоминания."
    : !today && alarms.length
      ? "Укажите часовой пояс колонки, чтобы события срабатывали вовремя."
      : !list.childElementCount
        ? "Нет активных таймеров, будильников и напоминаний."
        : "";
  status.hidden = !status.textContent;
}

async function loadSchedule() {
  const revision = ++scheduleRevision;
  try {
    const data = await action("schedule");
    if (revision === scheduleRevision) renderSchedule(data);
  } catch (e) {
    if (revision !== scheduleRevision) return;
    clearSchedule();
    $("scheduleStatus").textContent = e.message;
  }
}
