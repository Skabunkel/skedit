DATA_DIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
ICON_DIR := $(DATA_DIR)/icons/hicolor/scalable/apps
APP_DIR := $(DATA_DIR)/applications

.PHONY: install install-desktop uninstall

install:
	cargo install --path crates/skedit
	cargo install --path crates/cli
	-$(MAKE) install-desktop DATA_DIR="$(DATA_DIR)"

install-desktop:
	@if [ "$$(uname -s)" = "Linux" ]; then \
		install -Dm644 crates/skedit/assets/icon.svg "$(ICON_DIR)/skedit.svg" && \
		install -Dm644 crates/skedit/assets/skedit.desktop "$(APP_DIR)/skedit.desktop" && \
		echo "Installed icon to $(ICON_DIR)/skedit.svg and desktop entry to $(APP_DIR)/skedit.desktop"; \
		if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -f "$(DATA_DIR)/icons/hicolor/index.theme" ]; then \
			gtk-update-icon-cache -f -t "$(DATA_DIR)/icons/hicolor" >/dev/null 2>&1 || true; \
		fi; \
		if command -v update-desktop-database >/dev/null 2>&1; then \
			update-desktop-database "$(APP_DIR)" >/dev/null 2>&1 || true; \
		fi; \
	else \
		echo "Skipping Linux desktop icon install on $$(uname -s)"; \
	fi

uninstall:
	-cargo uninstall skedit ske
	rm -f "$(ICON_DIR)/skedit.svg" "$(APP_DIR)/skedit.desktop"
	@if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$(APP_DIR)" ]; then \
		update-desktop-database "$(APP_DIR)" >/dev/null 2>&1 || true; \
	fi
