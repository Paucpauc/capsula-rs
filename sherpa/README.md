# Потоковый Sherpa-ONNX на Капсуле Мини

При наличии `/home/sherpa/start.sh` агент запускает этот обработчик.
Модель Zipformer Small RU Vosk INT8 получает звук 16 кГц и список подсказок
из профиля и настроек устройств. Декодер использует modified beam search
с весом подсказок 2,5. Silero VAD работает на том же звуке.
Файл `/home/sherpa/log_text` включает запись распознанного текста в лог.

В логах `asr_min` означает минимальную по словам оценку. Для каждого слова
берётся геометрическое среднее оценок его токенов из `ys_probs`.
Пороги 0,12 и 0,07 для отчётливых команд экспериментальные. Числа нельзя напрямую сравнивать с TinyASR
или интерпретировать как процент правильно распознанных слов.

Перед подачей в VAD и декодер сигнал Speex усиливается в 8 раз.
При амплитуде выше 75% полной шкалы амплитуда плавно ограничивается.
В логе `compressed_pct` показывает долю таких отсчётов. Начиная с этой
версии `clip_pct` показывает долю предельных значений PCM16 на входе
Speex в обработчик до программного усиления.

## Подготовка комплекта

Из корня проекта запустите следующие команды с установленными Zig, xz,
Python с sentencepiece и pip. Для сборки выбрана glibc 2.33 на aarch64.

```sh
set -eu
mkdir -p target/sherpa-build
cd target/sherpa-build
mkdir -p kit/model headers
python3 -m pip download --no-deps --only-binary=:all: --platform manylinux2014_aarch64 sherpa-onnx-core==2.0.4
unzip -oq sherpa_onnx_core-2.0.4-*.whl -d arm
for f in onnxruntime_c_api.h onnxruntime_error_code.h onnxruntime_ep_c_api.h; do
    curl -fLsS "https://raw.githubusercontent.com/microsoft/onnxruntime/v1.28.2/include/onnxruntime/core/session/$f" -o "headers/$f"
done
for f in encoder.int8.onnx decoder.onnx joiner.int8.onnx tokens.txt bpe.model; do
    curl -fLsS "https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-small-ru-vosk-int8-2025-08-16/resolve/main/$f" -o "kit/model/$f"
done
python3 - <<'PY'
import sentencepiece as sp
s = sp.SentencePieceProcessor(model_file="kit/model/bpe.model")
with open("kit/model/bpe.vocab", "w") as f:
    for i in range(len(s)):
        print(s.id_to_piece(i), s.get_score(i), file=f)
PY
mv kit/model/bpe.model .
zig cc -target aarch64-linux-gnu.2.33 -O2 -s -Iarm/sherpa_onnx/include -Iheaders ../../sherpa/stream.c -Larm/sherpa_onnx/lib -lsherpa-onnx-c-api -lonnxruntime -Wl,--allow-shlib-undefined -o kit/stream
for lib in libonnxruntime.so libsherpa-onnx-c-api.so; do
    xz --check=crc32 -3 -c "arm/sherpa_onnx/lib/$lib" > "kit/$lib.xz"
done
cp ../../sherpa/start.sh ../../tinyasr/vad.onnx ../../tinyasr/LICENSE.silero kit/
```

Содержимое `kit` устанавливается в `/home/sherpa` с правом исполнения
для `stream`. При запуске агент создаёт закрытый каталог
`/tmp/capsula-asr`, где библиотеки занимают около 40 МиБ. После смены
библиотек убедитесь, что архивы новее распакованных файлов.
После перезапуска службы агента дождитесь ненулевого `samples`
в выводе `capsula-agent --check`. Загрузка может занять несколько десятков секунд.
