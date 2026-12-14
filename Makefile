.PHONY: build test lint fmt check plugin-test plugin-build install clean

build:
	cargo build --release

test:
	cargo test

fmt:
	cargo fmt

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

check: lint test

plugin-test:
	cd frontends/opencode && bun test

plugin-build:
	cd frontends/opencode && bun build src/tui.tsx --outdir dist \
		--external @opencode/plugin/tui --external @opentui/core \
		--external @opentui/solid --external solid-js

install: build
	install -Dm755 target/release/harn $(HOME)/.local/bin/harn
	rm -f $(HOME)/.local/bin/harnesser $(HOME)/.local/bin/hs
	mkdir -p $(HOME)/.config/harnesser
	ln -sfn $(CURDIR)/profiles $(HOME)/.config/harnesser/profiles

clean:
	cargo clean
	rm -rf frontends/opencode/dist
