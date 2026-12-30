# TinyASR для Капсулы Мини

Агент запускает отдельный ARM64-процесс `stream-warm --reuse` с путём сокета
перед флагом. Процесс читает из рабочего каталога `ru.tzf` и `vad.onnx`.
Готовый бинарник взят из локальной сборки для Капсулы. Модели распакованы
из `models/en-ru-uk.tzf.gz` и `models/silero_vad.onnx.gz` в
[ревизии TinyASR c2e03f2](https://github.com/dkaraush/tinyasr/tree/c2e03f26442ab2e4b9e14c3919a85eede2f86d84).
TinyASR и его модели распространяются с [Apache 2.0](LICENSE),
[Silero VAD](https://github.com/snakers4/silero-vad) с [MIT](LICENSE.silero).
Установка описана в [INSTALL.md](../INSTALL.md).

Для обычной сборки достаточно файлов в Git. Проверить их из корня проекта
можно командой `(cd tinyasr && shasum -a 256 -c SHA256SUMS)`.

В каждом сеансе перед событиями `partial` обработчик передаёт оценки
Silero по мере обработки аудио. Например, `{"type":"vad","end_ms":32,"p":0.021,"power_nano":20000,"clipped":0}`
описывает первые 32 мс. Поле `end_ms` отсчитывается от начала потока,
`p` — вероятность речи. Поле `power_nano` содержит средний квадрат
нормализованного сигнала, умноженный на 10⁹, `clipped` — число отсчётов
на границе диапазона из 512. В событии `partial` массив `scores` соответствует
словам `tail` в том же порядке. Для каждого слова это среднее геометрическое
вероятностей токенов с буквами или цифрами либо `null`, если их нет. При новом подключении отсчёт начинается заново.
Агент хранит последние пять секунд оценок для проверки запоздавших слов.

Агент задаёт подсказки через переменную окружения `CAPSULA_COMMANDS`,
по одной нормализованной фразе на строку. При запуске процесс получает
только имена и фразы. Код [commands.rs](commands.rs) используется в обоих
жадных декодерах, в потоке и при повторной проверке короткой реплики.
Он сравнивает варианты с началом и окончанием команды, сохраняя границы
слов. Бонус в логитах равен 0,8 для начала и 2,5 для полного совпадения.
Пустой токен остаётся пустым. Бонус не включается в оценки `scores`.
Без списка выбор остаётся прежним. Для проверки границ фраз процесс
оставляет в `tail` до пяти секунд токенов, включая соседние слова.

## Если нужно пересобрать обработчик

`stream.c` обслуживает сокет и повторно использует модель. `first_pass.py`
меняет исходники декодера в рабочей копии, ограничивает повторное
распознавание короткими фразами и корректирует оценку пустого токена.
Нужны Python 3, Git и инструменты из раздела сборки основного README.
Выполняйте из корня capsula-rs. Полный набор моделей загружать не требуется.

```sh
work=$(mktemp -d)
git clone --filter=blob:none --no-checkout https://github.com/dkaraush/tinyasr.git "$work/src"
git -C "$work/src" checkout c2e03f26442ab2e4b9e14c3919a85eede2f86d84 -- Cargo.toml src include LICENSE
python3 tinyasr/first_pass.py "$work/src"
target=aarch64-unknown-linux-gnu
cargo build --release --target "$target" --features c-api --manifest-path "$work/src/Cargo.toml" --target-dir "$work/build"
zig cc -target aarch64-linux-gnu.2.33 -O3 -s -Wall -Wextra -Werror -I"$work/src/include" tinyasr/stream.c "$work/build/$target/release/libtinyasr.a" -lpthread -ldl -lm -lunwind -o "$work/stream-warm"
```

После проверки новой сборки на колонке замените `tinyasr/stream-warm`
и обновите манифест командой
`(cd tinyasr && shasum -a 256 stream-warm ru.tzf vad.onnx > SHA256SUMS)`.
