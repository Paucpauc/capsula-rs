const { chromium } = require("playwright"),
  assert = require("assert");
(async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    const p = await browser.newPage({ viewport: { width: 360, height: 800 } });
    p.setDefaultTimeout(3500);
    let recentContext = false, showCosts = false;
    const schedule = { timezone: "UTC+03:00", today: 20261231, alarms: [], queued: [] };
    let output = { mode: "local", address: "" };
    const receivers = ["00:11:22:33:44:55", "11:22:33:44:55:66"].map(
      address => ({ name: "Колонка", address, paired: true }),
    );
    const tv = { name: "Экран", address: "cast:" + "a".repeat(32), model: "Model", type: "cast" };
    const bt = {
      enabled: true, name: "Капсула", discoverable: true,
      devices: [{name: "Телефон", address: "AA:BB:CC:DD:EE:FF", paired: true, connected: true}],
    };
    let calls = [],
      errors = [];
    p.on("pageerror", (e) => errors.push(e.message));
    await p.route("**/*", (route) => {
      let request = route.request(),
        path = new URL(request.url()).pathname;
      if (!path.startsWith("/api/"))
        return route.fulfill({
          path: "agent/src/web/" + (path == "/" ? "index.html" : path.slice(1)),
        });
      let data = request.postDataJSON();
      calls.push([path, data]);
      if (path === "/api/status" && !calls.some((x) => x[0] === "/api/login"))
        return route.fulfill({ status: 403, json: {} });
      if (path === "/api/costs") {
        const days = {};
        if (showCosts) {
          for (const i of [0, 1, 2, 4, 5, 6, 14, 60]) {
            days[20820 - i] = { sessions: 2, partial: i === 2 ? 1 : 0, seconds: 12 * (i + 1),
              voice: 0.01 * (i + 1), tokens: 0.001, search: i % 2 ? 0.01 : 0 };
          }
        }
        return route.fulfill({json: {today: 20820, zone: "UTC+03:00", days}});
      }
      if (path === "/api/microphone") {
        assert.equal(request.method(), "POST");
        const pcm = Buffer.alloc(32000);
        pcm.writeInt16LE(1024);
        return route.fulfill({contentType: "application/octet-stream", body: pcm});
      }
      if (path === "/api/profile") recentContext = data.recent_context;
      let v = { ok: true };
      if (path === "/api/status")
        v = {
          profile: {
            name: "Железяка",
            voice: "luciernaga",
            recent_context: recentContext,
            devices: [{ name: "Свет", type: "Освещение", actions: [
              {id:"light_on",name:"Включить",phrases:["включи свет"],method:"GET",url:"http://lamp/on"}
            ] }],
            phrases: { wake: ["маруся"], end: ["отбой"] },
          },
          log: "192.168.0.1:514",
          logging: true,
          address: "proxy.example:80",
          login: "alice",
          password: true,
          key: true,
          music: true,
          radio: "https://example.org/radio.m3u",
        };
      if (path === "/api/bluetooth") {
        const target = bt.devices.find((item) => item.address === data.address);
        if (data.command === "discover")
          bt.devices.push({name: "Кухня", address: "00:11:22:33:44:55", paired: false, connected: false});
        if (data.command === "pair") target.paired = true;
        if (data.command === "remove") bt.devices = bt.devices.filter((item) => item !== target);
        if (data.command === "link") target.connected = true;
        if (data.command === "disconnect") target.connected = false;
        if (data.command === "power") bt.enabled = data.enabled;
        v = bt;
        if (data.command === "outputs") v = { devices: receivers, output };
        if (data.command === "output") {
          output = { mode: data.mode, address: data.address };
          v = output;
        }
      }
      if (data.name === "schedule") v = schedule;
      if (data.name === "state")
        v = {
          status: "playing",
          title: "Проверка",
          source: "bluetooth",
          output,
          volume: 35,
        };
      if (data.name === "memory")
        v = {
          facts: { city: "Тест" },
          notes: { trip: { text: "Тест записи", updated: "2026-12-30" } },
        };
      if (path === "/api/yandex") v = { code: "123ABC", delay: 1 };
      return route.fulfill({ json: v });
    });
    const click = (sel) => p.locator(sel).click();
    await p.goto("https://capsula.example/");
    await click("#code");
    await p.fill("#pin", "1234");
    await click("#auth button");
    await p.waitForSelector("#sound.active");
    await click("#toggle");
    await p.waitForSelector("#receiver option:nth-child(3)", {state: "attached"});
    assert((await p.locator("#receiver option").last().textContent()).includes(receivers[1].address));
    await p.selectOption("#receiver", receivers[1].address);
    for (const mode of ["music", "both", "all", "local"]) {
      if (mode === "local") await p.selectOption("#receiver", "");
      else await p.selectOption("#outputMode", mode);
      await click("#applyOutput");
      await p.waitForSelector("#applyOutput:disabled:text('Переключить')");
      assert.deepEqual(output, {mode, address: mode === "local" ? "" : receivers[1].address});
    }
    assert(await p.isHidden("#outputMode"));
    assert((await p.textContent("#outputStatus")).includes("Капсула"));
    receivers.push(tv);
    await click("#refreshOutputs");
    await p.waitForSelector("#receiver option:nth-child(4)", {state: "attached"});
    await p.selectOption("#receiver", tv.address);
    assert(await p.isHidden("#outputMode"));
    assert((await p.textContent("#outputHint")).includes("Google Cast"));
    await click("#applyOutput");
    await p.waitForSelector("#applyOutput:disabled:text('Переключить')");
    assert.deepEqual(output, {mode:"music", address:tv.address});
    assert((await p.textContent("#outputStatus")).includes("Экран"));
    for (const id of ["sound", "memory", "assistant", "schedule", "costs", "devices", "bluetooth", "stations", "network"]) {
      await click("[data-page=" + id + "]");
      await p.waitForTimeout(100);
      assert(
        await p.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
        id + " overflow",
      );
      if (id === "schedule") {
        await p.waitForSelector("#scheduleStatus:text('Нет активных')");
        schedule.timer = { action: "control_player", value: "pause" };
        schedule.timer_seconds = 3723;
        schedule.alarms = [
          {time:"09:05", date_yyyymmdd:20270101, action:"control_device", value:"light_on", label:"Свет · Включить"},
          {time:"07:30", weekdays:[1,2,3,4,5], action:"ring", value:""},
          {time:"20:00", date_yyyymmdd:20261231, action:"say", value:"Забрать посылку"},
          {time:"10:00", weekdays:[6,7], action:"radio", value:"Джаз"},
        ];
        await click("[data-page=schedule]");
        await p.waitForSelector("[role=timer]:text('01:02:03')");
        await p.waitForSelector("[role=timer]:text('01:02:02')");
        const items = await p.locator(".scheduleItem").allTextContents();
        assert(items[0].includes("Сегодня, 31 декабря") && items[0].includes("Забрать посылку"));
        assert(items[1].includes("Завтра, 1 января") && items[1].includes("Свет · Включить"));
        assert(items[2].includes("По будням") && items[3].includes("По выходным"));
        assert((await p.textContent(".countdown")).includes("Поставить на паузу"));
        if (process.env.SCHEDULE_PREVIEW) {
          await p.locator("#schedule").screenshot({path:"target/schedule-mobile.png"});
          await p.setViewportSize({width:960,height:900});
          await p.locator("#schedule").screenshot({path:"target/schedule-desktop.png"});
          await p.setViewportSize({width:360,height:800});
        }
        schedule.timer = null;
        schedule.ringing = schedule.ringing_timer = true;
        schedule.queued = [{id:0,action:"ask",value:"<img src=x>" + "а".repeat(320)}];
        schedule.alarms = [
          {time:"22:30", weekdays:[1,4], action:"control_device",value:"missing"},
          {time:"23:00", weekdays:[7], action:"set_audio_output",value:JSON.stringify({device:"Кухня",mode:"music"})},
        ];
        await click("[data-page=schedule]");
        await p.waitForSelector(".scheduleAlert:text('Звонит таймер')");
        const text = await p.textContent("#scheduleList");
        assert(text.includes("Ожидают выполнения") && text.includes("<img src=x>"));
        assert(text.includes("Действие недоступно · missing") && text.includes("Музыка · Кухня"));
        assert.equal(await p.locator("#scheduleList img, [role=timer]").count(), 0);
        assert(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      }
      if (id === "costs") {
        assert.equal(await p.textContent("#scheduleList"), "");
        await p.waitForSelector("#costMessage:text('нет завершённых')");
        showCosts = true;
        await click("[data-page=costs]");
        await p.waitForSelector("#costPlot rect");
        assert.equal(await p.textContent("#costTotal"), "$0.2660");
        assert.equal(await p.textContent("#costToday"), "$0.0110");
        assert(await p.isVisible("#costWarning"));
        await p.locator("#costPlot").press("ArrowLeft");
        assert((await p.textContent("#costDetail")).includes("$0.0310"));
        await click("[data-days='30']");
        assert.equal(await p.textContent("#costTotal"), "$0.4170");
        await click("[data-days='90']");
        assert.equal(await p.textContent("#costTotal"), "$1.0280");
        await click("[data-days='7']");
        assert(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        if (process.env.COST_PREVIEW) {
          await p.locator("#costs").screenshot({path:"target/costs-mobile.png"});
          await p.setViewportSize({width:960,height:900});
          await p.locator("#costs").screenshot({path:"target/costs-desktop.png"});
          await p.setViewportSize({width:360,height:800});
        }
      }
      if (id === "memory") {
        await click(".item button >> nth=0");
        assert.equal(await p.inputValue("#content"), "Тест");
      }
      if (id === "bluetooth") {
        await click("#btSaved button:text('Отключить')");
        await click("#btSaved button:text('Подключить')");
        await click("#btScan");
        await click("#btNearby button:text('Создать пару')");
        await p.waitForSelector("#btSaved strong:text('Кухня')");
        assert(bt.devices[1].paired);
        const remove = "#btSaved .item:has-text('Кухня') button:text('Удалить')";
        p.once("dialog", dialog => dialog.dismiss());
        await click(remove);
        assert.equal(bt.devices.length, 2);
        p.once("dialog", dialog => dialog.accept());
        await click(remove);
        await p.waitForSelector("#btSaved strong:text('Кухня')", {state: "detached"});
        assert.equal(bt.devices.length, 1);
        await click("#btPower");
        await p.waitForSelector("#btPower:text('Включить')");
        assert(await p.isDisabled("#btScan"));
        await click("#btPower");
        await p.waitForSelector("#btPower:text('Выключить')");
        assert(bt.enabled);
      }
      if (id === "devices") {
        assert.equal(await p.inputValue(".deviceName"), "Свет");
        await click(".addAction");
        await click(".deviceAction:last-child .remove");
        await click("#addDevice");
        const card = p.locator(".device").last();
        await card.locator(".deviceName").fill("Кухня");
        await card.locator(".kind").fill("Вентилятор");
        await card.locator(".actionName").fill("Запуск");
        await card.locator(".variants").fill("включи обдув, запусти вентилятор");
        await card.locator(".method").selectOption("POST");
        await card.locator(".url").fill("http://fan/start");
        await card.locator(".body").fill('{"speed":2}');
        await click("#deviceForm .primary");
        await p.waitForSelector("#toast:text('Устройства сохранены')");
        const devices = calls.find(([path]) => path === "/api/devices")[1].devices;
        assert.equal(devices[0].actions[0].id, "light_on");
        const item = devices[1].actions[0];
        assert(item.id);
        assert.equal(item.method, "POST");
        assert.equal(item.body, '{"speed":2}');
        assert.deepEqual(item.phrases, ["включи обдув", "запусти вентилятор"]);
        await card.locator(".remove").first().click();
        assert.equal(await p.locator(".device").count(), 1);
      }
      if (id === "assistant") {
        assert(!calls.some(([path]) => path === "/api/microphone"));
        await click("#micRecord");
        await p.waitForSelector("#micAudio");
        await p.waitForFunction(() => document.querySelector("#micAudio").duration === 1);
        const wav = await p.locator("#micAudio").evaluate(async (audio) => {
          audio.muted = true;
          await audio.play();
          audio.pause();
          const view = new DataView(await (await fetch(audio.src)).arrayBuffer());
          return [view.getUint32(24,true), view.getUint32(40,true), view.getInt16(44,true)];
        });
        assert.deepEqual(wav, [16000, 32000, 8192]);
        assert(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        await click("#micClear");
        assert.equal(await p.getAttribute("#micAudio", "src"), null);
        assert.equal(await p.isChecked("#recentContext"), false);
        await p.check("#recentContext");
        await click("#profile button");
        await p.waitForSelector("#toast:text('Настройки ассистента сохранены')");
        assert.equal(recentContext, true);
        await p.reload();
        await click("[data-page=assistant]");
        assert.equal(await p.isChecked("#recentContext"), true);
        await p.uncheck("#recentContext");
        await click("#profile button");
        await p.waitForSelector("#toast:text('Настройки ассистента сохранены')");
        assert.equal(recentContext, false);
      }
    }
    assert.equal(await p.inputValue("#password"), "");
    assert.equal(await p.inputValue("#login"), "alice");
    await click("#pair");
    await p.waitForSelector("#paircode");
    await p.waitForTimeout(1200);
    assert(calls.some((x) => x[1].args?.action === "pause"));
    assert(calls.some((x) => x[0] === "/api/poll"));
    assert(calls.some((x) => x[0] === "/api/profile"));
    await click("#out");
    await p.waitForSelector("#lock");
    assert.equal(await p.textContent("#costTotal"), "");
    assert.deepEqual(errors, []);
    console.log(
      "mobile login, player, profile, devices, Bluetooth, memory, network, OAuth, logout OK",
    );
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
