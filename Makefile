# Somewhere Desktop (Rune) — macOS, Linux, and Windows client.

.PHONY: run build check fmt clippy clippy-live test pins tokens path-deps codesign mobile hooks snap snap-all qa-remote install install-dev open clean

CARGO ?= cargo
SCENE ?= overview
THEME ?= dark
SNAP_OUT ?= /tmp/somewhere-desktop-$(SCENE)-$(THEME).png
QA_INSTANCE ?= boat
QA_OUT ?= /tmp/somewhere-desktop-qa
INSTALL_DIR ?= /Applications

run:
	$(CARGO) run

build:
	$(CARGO) build

fmt:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --all-targets -- -D warnings

clippy-live:
	$(CARGO) clippy --features plugged-in-live --all-targets -- -D warnings

test:
	$(CARGO) test

pins:
	python3 scripts/check-rune-pins.py
	python3 scripts/check-plugged-in-pins.py --self-test
	python3 scripts/check-plugged-in-pins.py

tokens:
	python3 scripts/check-design-tokens.py

path-deps:
	python3 scripts/check-path-deps.py

codesign:
	python3 scripts/check-codesign.py

mobile:
	python3 mobile/scripts/check-mobile-shells.py

check: pins tokens path-deps codesign mobile fmt clippy clippy-live test

hooks:
	git config core.hooksPath .githooks

snap:
	$(CARGO) run -- --snap "$(SNAP_OUT)" --scene "$(SCENE)" --theme "$(THEME)"

snap-all:
	@mkdir -p /tmp/somewhere-desktop-snaps
	@for scene in overview machines machines-mobile machines-mobile-embedded machines-controls federated-mesh vpn vpn-form vpn-discover vpn-code-entry operations devices devices-remote devices-screen devices-relayed linux-settings windows-settings settings-updates updates fleet-convergence offline; do \
		for theme in dark light; do \
			$(CARGO) run -- --snap "/tmp/somewhere-desktop-snaps/$$scene-$$theme.png" --scene "$$scene" --theme "$$theme"; \
		done; \
	done
	@echo "Rendered scenes to /tmp/somewhere-desktop-snaps/"

qa-remote:
	uv run --no-project --python 3.14 ../somewhere/tools/scripts/boat-desktop-qa.py smoke \
		--app somewhere-desktop --instance "$(QA_INSTANCE)" --local-src . --out "$(QA_OUT)"

install:
	bash scripts/install-macos.sh --profile release --dir "$(INSTALL_DIR)" --open

install-dev:
	bash scripts/install-macos.sh --profile dev --dir "$(INSTALL_DIR)" --open

open:
	open -a "$(INSTALL_DIR)/Somewhere.app"

clean:
	$(CARGO) clean
