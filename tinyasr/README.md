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
