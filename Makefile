# vfm - a vim-like terminal file manager
#
#   make                       build
#   make install               install for your user  (~/.local)
#   sudo make install          install system-wide    (/usr)
#   sudo make clean install    same, from a clean build

CARGO   ?= cargo
BIN     := vfm
TARGET  := target/release/$(BIN)

ifeq ($(shell id -u),0)
PREFIX  ?= /usr
else
PREFIX  ?= $(HOME)/.local
endif
BINDIR  ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
APPDIR  := $(DATADIR)/applications
ICONDIR := $(DATADIR)/icons/hicolor/scalable/apps
# xdg-desktop-portal reads backends from this one folder only, whatever PREFIX is
PORTALDIR ?= /usr/share/xdg-desktop-portal/portals
# the vfm 'make default' points the desktop at: the one in PATH (e.g. after sudo make install)
INSTALLED = $(shell command -v $(BIN) || echo $(BINDIR)/$(BIN))

# Under sudo, compile as the user who ran sudo: target/ stays theirs and
# their Rust toolchain (e.g. rustup's ~/.cargo/bin) is the one used.
ifneq ($(SUDO_USER),)
SUDO_HOME := $(shell getent passwd $(SUDO_USER) | cut -d: -f6)
AS_USER   := sudo -u $(SUDO_USER) env HOME=$(SUDO_HOME) PATH=$(SUDO_HOME)/.cargo/bin:$(PATH)
endif

.PHONY: all build debug run test check fmt lint install install-portal uninstall default undefault dist clean help

all: build

build: ## Build an optimized release binary
ifneq ($(SUDO_USER),)
	@# a root build from before this rule existed may have left target/ owned by root
	@if [ -d target ]; then chown -R $(SUDO_USER): target; fi
endif
	$(AS_USER) $(CARGO) build --release

debug: ## Build a debug binary
	$(CARGO) build

run: ## Build and run in this terminal (pass a start dir with ARGS=~/foo)
	$(CARGO) run --release -- $(ARGS)

test: ## Run unit tests
	$(CARGO) test

check: ## Type-check without building
	$(CARGO) check

fmt: ## Format the source
	$(CARGO) fmt

lint: ## Run clippy
	$(CARGO) clippy -- -D warnings

install: build ## Install binary, .desktop entry and icon (sudo: /usr, else ~/.local)
	install -Dm755 $(TARGET) $(DESTDIR)$(BINDIR)/$(BIN)
	install -d $(DESTDIR)$(APPDIR)
	sed 's|@BINDIR@|$(BINDIR)|g' data/vfm.desktop.in > $(DESTDIR)$(APPDIR)/vfm.desktop
	chmod 644 $(DESTDIR)$(APPDIR)/vfm.desktop
	install -Dm644 data/vfm.svg $(DESTDIR)$(ICONDIR)/vfm.svg
ifeq ($(shell id -u),0)
	install -Dm644 data/vfm.portal $(DESTDIR)$(PORTALDIR)/vfm.portal
endif
ifeq ($(DESTDIR),)
	-@update-desktop-database -q $(APPDIR) 2>/dev/null || true
	-@gtk-update-icon-cache -q -t -f $(DATADIR)/icons/hicolor 2>/dev/null || true
endif
	@echo "installed $(DESTDIR)$(BINDIR)/$(BIN) and its menu entry"
	@echo "make vfm your file manager, Open / Save dialogs included: $(BINDIR)/$(BIN) --set-default"

install-portal: ## Only add vfm.portal, for Open / Save dialogs with a ~/.local install (needs sudo)
	install -Dm644 data/vfm.portal $(DESTDIR)$(PORTALDIR)/vfm.portal

uninstall: ## Remove binary, .desktop entry and icon (keeps your settings)
	rm -f $(DESTDIR)$(BINDIR)/$(BIN) $(DESTDIR)$(APPDIR)/vfm.desktop $(DESTDIR)$(ICONDIR)/vfm.svg
ifeq ($(shell id -u),0)
	rm -f $(DESTDIR)$(PORTALDIR)/vfm.portal
endif
ifeq ($(DESTDIR),)
	-@update-desktop-database -q $(APPDIR) 2>/dev/null || true
	-@gtk-update-icon-cache -q -t -f $(DATADIR)/icons/hicolor 2>/dev/null || true
endif

default: ## Make vfm your file manager: folders, "Show in folder", Open / Save dialogs (no sudo)
ifeq ($(shell id -u),0)
	@echo "run 'make default' as yourself, not with sudo: the default app is a per-user setting"; exit 1
endif
	$(INSTALLED) --set-default

undefault: ## Undo 'make default'
	$(INSTALLED) --unset-default

VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
DIST    := vfm-$(VERSION)-$(shell uname -m)-linux

dist: build ## Make a release tarball (binary, installer, menu entry, icon) in target/
	rm -rf target/$(DIST) && mkdir -p target/$(DIST)
	install -m755 $(TARGET) target/$(DIST)/vfm && strip target/$(DIST)/vfm
	install -m755 data/install.sh target/$(DIST)/install.sh
	install -m644 data/vfm.desktop.in data/vfm.svg data/vfm.portal README.md target/$(DIST)/
	tar -C target -czf target/$(DIST).tar.gz $(DIST)
	cd target && sha256sum $(DIST).tar.gz > $(DIST).tar.gz.sha256
	@echo "made target/$(DIST).tar.gz"

clean: ## Remove build artifacts
ifneq ($(SUDO_USER),)
	rm -rf target
else
	$(CARGO) clean
endif

help: ## Show this help
	@grep -E '^[a-z]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "} {printf "  \033[36m%-10s\033[0m %s\n", $$1, $$2}'
