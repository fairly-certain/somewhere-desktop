# Somewhere Desktop (Rune) — macOS, Linux, and Windows client.

.PHONY: run build check check-fast fmt clippy clippy-live test pins tokens path-deps deny codesign mobile ast-grep ruff lint-scopes guard-parity lint-planted test-scripts test-video-scripts hooks snap snap-all qa-remote install install-release install-dev open clean

# Recipes assume bash. Stock macOS GNU Make 3.81 ignores `.SHELLFLAGS`, so every multi-command
# recipe that must fail fast starts its shell with an explicit `set -eu`.
SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c

UNAME_S := $(shell uname -s)
CARGO ?= cargo
DIST_CARGO_ENV := env -u RUSTUP_TOOLCHAIN -u RUSTFLAGS -u CARGO_BUILD_BUILD_DIR
# Auto-wire Ohm's shared build directory and bundled wild linker on Linux x86_64 ONLY for
# pure local development goals. Stock Rust, empty goals, install/install-release, codesign,
# qa-remote, hooks, open, clean, and mixed invocations are left untouched.
OHM_DEV_GOALS := run build check check-fast fmt clippy clippy-live test pins tokens path-deps deny mobile ast-grep ruff lint-scopes guard-parity lint-planted test-scripts test-video-scripts snap snap-all install-dev
ifeq ($(RUSTUP_TOOLCHAIN),ohm)
ifneq ($(strip $(MAKECMDGOALS)),)
ifeq ($(filter-out $(OHM_DEV_GOALS),$(MAKECMDGOALS)),)
export CARGO_BUILD_BUILD_DIR ?= $(HOME)/.cache/ohm-build-dir
ifeq ($(shell uname -s)-$(shell uname -m),Linux-x86_64)
export RUSTFLAGS :=
endif
endif
endif
endif
ifeq ($(UNAME_S),Linux)
ifneq ($(wildcard /usr/lib/x86_64-linux-gnu),)
export LD_LIBRARY_PATH := $(if $(LD_LIBRARY_PATH),$(if $(filter /usr/lib/x86_64-linux-gnu,$(subst :, ,$(LD_LIBRARY_PATH))),$(LD_LIBRARY_PATH),$(LD_LIBRARY_PATH):/usr/lib/x86_64-linux-gnu),/usr/lib/x86_64-linux-gnu)
endif
export RUST_MIN_STACK ?= 8388608
endif
SCENE ?= overview
THEME ?= dark
SNAP_OUT ?= /tmp/somewhere-desktop-$(SCENE)-$(THEME).png
QA_INSTANCE ?= boat
QA_OUT ?=
SOMEWHERE_DIR ?= ../somewhere
INSTALL_DIR ?= /Applications

run:
	$(CARGO) run

build:
	$(CARGO) build

fmt:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

clippy-live:
	$(CARGO) clippy -p somewhere-desktop --features plugged-in-live --all-targets -- -D warnings

test:
	$(CARGO) test --workspace

pins:
	python3 scripts/check-rune-pins.py --self-test
	python3 scripts/check-rune-pins.py
	python3 scripts/check-plugged-in-pins.py --self-test
	python3 scripts/check-plugged-in-pins.py

tokens:
	python3 scripts/check-design-tokens.py

path-deps:
	python3 scripts/check-path-deps.py
	python3 scripts/check-crate-deps.py --self-test
	python3 scripts/check-crate-deps.py
	python3 scripts/check-contract-samples.py --self-test
	python3 scripts/check-contract-samples.py

# cargo-deny over deny.toml: advisories, bans, licences and sources. Optional locally, required in CI.
deny:
	@set -eu; \
	if command -v cargo-deny >/dev/null 2>&1; then \
		cargo deny check --deny advisory-not-detected --deny unnecessary-skip; \
	elif [ -n "$${CI:-}" ]; then \
		echo "error: cargo-deny is required in CI (cargo install cargo-deny --locked)" >&2; \
		exit 1; \
	else \
		echo "warning: cargo-deny not installed; skipping deny check locally" >&2; \
	fi

# Every rule's `files:` glob must match a real file and every rule needs planted cases.
lint-scopes:
	python3 scripts/check-lint-scopes.py --self-test
	python3 scripts/check-lint-scopes.py

# Every scripts/check-*.py run by `make check` must also run in .github/workflows/check.yml.
guard-parity:
	python3 scripts/check-guard-parity.py --self-test
	python3 scripts/check-guard-parity.py

lint-planted:
	bash lint/planted/check.sh

# Runs every scripts/test_*.py suite, discovered rather than listed so a new suite cannot be
# silently skipped. test_video_spectrogram_eval.py stays out: it needs numpy/PIL/matplotlib and
# has its own target (test-video-scripts) with a uv fallback.
test-scripts:
	@set -eu; \
	suites="$$(ls scripts/test_*.py 2>/dev/null | grep -v '/test_video_spectrogram_eval\.py$$' || true)"; \
	if [ -z "$$suites" ]; then \
		echo "error: no scripts/test_*.py suites found; test-scripts would pass vacuously" >&2; \
		exit 1; \
	fi; \
	for t in $$suites; do \
		if [ ! -f "$$t" ]; then \
			echo "error: missing script test suite $$t" >&2; \
			exit 1; \
		fi; \
		echo "==> $$t"; \
		python3 -B "$$t"; \
	done

test-video-scripts:
	@set -eu; \
	t="scripts/test_video_spectrogram_eval.py"; \
	if [ ! -f "$$t" ]; then \
		echo "error: missing script test suite $$t" >&2; \
		exit 1; \
	fi; \
	echo "==> $$t"; \
	if python3 -c "import numpy, PIL, matplotlib, loguru" >/dev/null 2>&1; then \
		python3 -B "$$t"; \
	elif command -v uv >/dev/null 2>&1; then \
		uv run --no-project --with numpy --with pillow --with matplotlib --with loguru python3 -B "$$t"; \
	else \
		echo "error: $$t requires numpy/pillow/matplotlib/loguru or uv" >&2; \
		exit 1; \
	fi

codesign:
	python3 scripts/check-codesign.py

mobile:
	python3 mobile/scripts/check-mobile-shells.py

ast-grep:
	bash scripts/ast-grep.sh

ruff:
	@set -eu; \
	if command -v ruff >/dev/null 2>&1; then \
		ruff check scripts/; \
	else \
		uvx ruff@0.17.8 check scripts/; \
	fi

check-fast: fmt clippy build

check: pins tokens path-deps deny codesign mobile ast-grep ruff lint-scopes guard-parity test-scripts fmt clippy clippy-live lint-planted test

hooks:
	@set -eu; \
	current="$$(git config --get core.hooksPath || true)"; \
	if [ -n "$$current" ] && [ "$$current" != ".githooks" ] && [ "$${FORCE:-0}" != "1" ]; then \
		echo "error: core.hooksPath is already set to '$$current' (re-run with FORCE=1 to override)" >&2; \
		exit 1; \
	fi; \
	git config core.hooksPath .githooks

snap:
	$(CARGO) run -- --snap "$(SNAP_OUT)" --scene "$(SCENE)" --theme "$(THEME)"

snap-all:
	@set -eu; \
	mkdir -p /tmp/somewhere-desktop-snaps; \
	for scene in overview machines machines-mobile machines-mobile-embedded machines-controls machines-folder machines-attached-port machines-fan-in machines-binding-stale federated-mesh vpn vpn-form vpn-discover vpn-code-entry operations devices devices-remote devices-screen devices-relayed linux-settings windows-settings settings-updates updates fleet-convergence offline; do \
		for theme in dark light; do \
			$(CARGO) run -- --snap "/tmp/somewhere-desktop-snaps/$$scene-$$theme.png" --scene "$$scene" --theme "$$theme"; \
		done; \
	done
	@echo "Rendered scenes to /tmp/somewhere-desktop-snaps/"

qa-remote:
	@if [ ! -f "$(SOMEWHERE_DIR)/tools/scripts/boat-desktop-qa.py" ]; then \
		echo "error: $(SOMEWHERE_DIR)/tools/scripts/boat-desktop-qa.py not found (set SOMEWHERE_DIR=/path/to/somewhere)" >&2; \
		exit 1; \
	fi
	uv run --no-project --python 3.14 "$(SOMEWHERE_DIR)/tools/scripts/boat-desktop-qa.py" smoke \
		--app somewhere-desktop --instance "$(QA_INSTANCE)" --local-src .$(if $(strip $(QA_OUT)), --out "$(QA_OUT)")

install:
ifeq ($(UNAME_S),Linux)
	$(DIST_CARGO_ENV) bash scripts/install-linux.sh --profile fast-release --no-deps
else
	$(DIST_CARGO_ENV) bash scripts/install-macos.sh --profile fast-release --dir "$(INSTALL_DIR)" --open
endif

install-release:
ifeq ($(UNAME_S),Linux)
	$(DIST_CARGO_ENV) bash scripts/install-linux.sh --profile release --no-deps
else
	$(DIST_CARGO_ENV) bash scripts/install-macos.sh --profile release --dir "$(INSTALL_DIR)" --open
endif

install-dev:
ifeq ($(UNAME_S),Linux)
	bash scripts/install-linux.sh --profile dev --no-deps
else
	bash scripts/install-macos.sh --profile dev --dir "$(INSTALL_DIR)" --open
endif

open:
	open -a "$(INSTALL_DIR)/Somewhere.app"

clean:
	$(CARGO) clean
