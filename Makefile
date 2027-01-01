UI_TARGET = aarch64-unknown-linux-gnu
TARGET = aarch64-unknown-linux-musl
.PHONY: test build

test:
	cd tools/btoutput && go test ./...
	cargo test --locked --workspace
	cargo build --locked --workspace
	python3 tests/smoke.py target/debug/capsula-run
	python3 tests/ui_udp.py target/debug/capsula-ui
	python3 tests/player.py target/debug/capsula-player
	for f in device/*.sh; do sh -n "$$f" || exit 1; done

build:
	cargo build --release --target $(TARGET) --bin capsula-run
	cargo build --release --target $(UI_TARGET) --bin capsula-ui
	cargo build --locked -p capsula-agent -p capsula-player --release --target $(UI_TARGET)

.PHONY: package
target/btoutput: $(wildcard tools/btoutput/*.go) tools/btoutput/go.mod tools/btoutput/go.sum
	mkdir -p target
	cd tools/btoutput && CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -trimpath -ldflags='-s -w' -o ../../target/btoutput .

package: build target/btoutput
	mkdir -p target/native-kit
	cp -f target/$(TARGET)/release/capsula-run target/$(UI_TARGET)/release/capsula-ui target/$(UI_TARGET)/release/capsula-player target/$(UI_TARGET)/release/capsula-agent target/btoutput runtime/microp/micro_hal/bins/btoutput.LICENSE device/*.sh target/native-kit/
	cd target/native-kit && shasum -a 256 capsula-run capsula-ui capsula-player capsula-agent btoutput btoutput.LICENSE *.sh > SHA256SUMS
	cd target/native-kit && COPYFILE_DISABLE=1 tar -cf ../capsula-rs.tar capsula-run capsula-ui capsula-player capsula-agent btoutput btoutput.LICENSE *.sh SHA256SUMS

.PHONY: standalone
standalone: package
	cd tinyasr && shasum -a 256 -c SHA256SUMS
	for f in runtime/*.sh; do sh -n "$$f" || exit 1; done
	set -eu; kit=$$(mktemp -d target/standalone.XXXXXX); trap 'rm -rf "$$kit"' EXIT; \
	mkdir "$$kit/capsula-rs" "$$kit/tinyasr"; \
	cp $(addprefix target/native-kit/,capsula-run capsula-ui capsula-player capsula-agent) device/service.sh device/memory.sh runtime/stack.sh "$$kit/capsula-rs/"; \
	cp tinyasr/stream-warm tinyasr/ru.tzf tinyasr/vad.onnx tinyasr/LICENSE* "$$kit/tinyasr/"; \
	cp -R runtime/microp "$$kit/"; \
	cp target/btoutput "$$kit/microp/micro_hal/bins/"; \
	cp runtime/a_settings.ini runtime/micro_agent.syslog runtime/first-install.sh LICENSE "$$kit/"; \
	(cd "$$kit"; \
	shasum -a 256 capsula-rs/* microp/*/bins/* tinyasr/* a_settings.ini micro_agent.syslog first-install.sh LICENSE > SHA256SUMS; \
	COPYFILE_DISABLE=1 tar -cf ../capsula-rs-full.tar capsula-rs microp tinyasr a_settings.ini micro_agent.syslog first-install.sh LICENSE SHA256SUMS)
	python3 tests/standalone.py
