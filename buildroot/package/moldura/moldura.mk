################################################################################
#
# moldura
#
################################################################################

MOLDURA_VERSION = 0.1.0
MOLDURA_SITE = $(BR2_EXTERNAL_MOLDURA_PATH)/..
MOLDURA_SITE_METHOD = local
MOLDURA_OVERRIDE_SRCDIR_RSYNC_EXCLUSIONS = --exclude=/output --exclude=/buildroot-src --exclude=/target --exclude=/test-artifacts --exclude=/tests/visual/node_modules --exclude=/.br-* --exclude=/dist
MOLDURA_LICENSE = MIT
MOLDURA_LICENSE_FILES = LICENSE

MOLDURA_DEPENDENCIES = libdrm mesa3d

MOLDURA_MSRV = 1.88.0
MOLDURA_GIT_VERSION := $(shell git -C $(BR2_EXTERNAL_MOLDURA_PATH)/.. describe --tags --always --dirty 2>/dev/null || echo "$(MOLDURA_VERSION)")
MOLDURA_BOARD_NAME ?= rpi4
MOLDURA_DEFAULT_UPDATE_URL ?=
MOLDURA_CARGO_TARGET_DIR ?= $(@D)/target

MOLDURA_CARGO_ENV = \
	CARGO_TARGET_DIR="$(MOLDURA_CARGO_TARGET_DIR)" \
	MOLDURA_VERSION="$(MOLDURA_GIT_VERSION)" \
	MOLDURA_BOARD="$(MOLDURA_BOARD_NAME)" \
	MOLDURA_DEFAULT_UPDATE_URL="$(MOLDURA_DEFAULT_UPDATE_URL)"

define MOLDURA_BUILD_CMDS
	@ver="$$($(HOST_DIR)/bin/rustc --version | awk '{print $$2}')"; \
	if [ -z "$$ver" ] || [ "$$(printf '%s\n%s\n' '$(MOLDURA_MSRV)' "$$ver" | sort -V | head -n1)" != "$(MOLDURA_MSRV)" ]; then \
		echo "error: Buildroot host-rustc '$$ver' does not satisfy Moldura MSRV $(MOLDURA_MSRV)" >&2; \
		exit 1; \
	fi
	cd $(@D) && \
	if [ -d "$(@D)/vendor" ]; then \
		$(TARGET_MAKE_ENV) \
			$(TARGET_CONFIGURE_OPTS) \
			$(PKG_CARGO_ENV) \
			$(MOLDURA_CARGO_ENV) \
			cargo build \
				--offline \
				--release \
				--manifest-path Cargo.toml \
				--locked \
				-p moldura-display --no-default-features --features drm-backend && \
		$(TARGET_MAKE_ENV) \
			$(TARGET_CONFIGURE_OPTS) \
			$(PKG_CARGO_ENV) \
			$(MOLDURA_CARGO_ENV) \
			cargo build \
				--offline \
				--release \
				--manifest-path Cargo.toml \
				--locked \
				-p moldura-web; \
	else \
		$(TARGET_MAKE_ENV) \
			$(TARGET_CONFIGURE_OPTS) \
			$(PKG_CARGO_ENV) \
			CARGO_HOME="$(or $(BR2_DL_DIR),$(@D)/.cargo-home)/cargo-home" \
			CARGO_NET_OFFLINE=false \
			$(MOLDURA_CARGO_ENV) \
			cargo build \
				--release \
				--manifest-path Cargo.toml \
				--locked \
				-p moldura-display --no-default-features --features drm-backend && \
		$(TARGET_MAKE_ENV) \
			$(TARGET_CONFIGURE_OPTS) \
			$(PKG_CARGO_ENV) \
			CARGO_HOME="$(or $(BR2_DL_DIR),$(@D)/.cargo-home)/cargo-home" \
			CARGO_NET_OFFLINE=false \
			$(MOLDURA_CARGO_ENV) \
			cargo build \
				--release \
				--manifest-path Cargo.toml \
				--locked \
				-p moldura-web; \
	fi
endef

define MOLDURA_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(MOLDURA_CARGO_TARGET_DIR)/$(RUSTC_TARGET_NAME)/release/moldura-display \
		$(TARGET_DIR)/usr/bin/moldura-display
	$(TARGET_STRIP) $(TARGET_DIR)/usr/bin/moldura-display
	$(INSTALL) -D -m 0755 $(MOLDURA_CARGO_TARGET_DIR)/$(RUSTC_TARGET_NAME)/release/moldura-web \
		$(TARGET_DIR)/usr/bin/moldura-web
	$(TARGET_STRIP) $(TARGET_DIR)/usr/bin/moldura-web
	$(INSTALL) -D -m 0755 $(MOLDURA_CARGO_TARGET_DIR)/$(RUSTC_TARGET_NAME)/release/moldura-reboot \
		$(TARGET_DIR)/usr/sbin/moldura-reboot
	$(TARGET_STRIP) $(TARGET_DIR)/usr/sbin/moldura-reboot
endef

$(eval $(cargo-package))
