################################################################################
#
# moldura
#
################################################################################

MOLDURA_VERSION = 0.1.0
MOLDURA_SITE = $(BR2_EXTERNAL_MOLDURA_PATH)/..
MOLDURA_SITE_METHOD = local
MOLDURA_LICENSE = MIT

MOLDURA_DEPENDENCIES = libdrm mesa3d

MOLDURA_MSRV = 1.88.0
MOLDURA_GIT_VERSION := $(shell git -C $(BR2_EXTERNAL_MOLDURA_PATH)/.. describe --tags --always --dirty 2>/dev/null || echo "$(MOLDURA_VERSION)")
MOLDURA_BOARD_NAME ?= rpi4
MOLDURA_DEFAULT_UPDATE_URL ?=

MOLDURA_CARGO_ENV = \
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
	$(TARGET_MAKE_ENV) \
		$(TARGET_CONFIGURE_OPTS) \
		$(PKG_CARGO_ENV) \
		$(MOLDURA_CARGO_ENV) \
		cargo build \
			--offline \
			--release \
			--manifest-path Cargo.toml \
			--locked \
			-p moldura-display --no-default-features --features drm-backend
	cd $(@D) && \
	$(TARGET_MAKE_ENV) \
		$(TARGET_CONFIGURE_OPTS) \
		$(PKG_CARGO_ENV) \
		$(MOLDURA_CARGO_ENV) \
		cargo build \
			--offline \
			--release \
			--manifest-path Cargo.toml \
			--locked \
			-p moldura-web
endef

define MOLDURA_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(@D)/target/$(RUSTC_TARGET_NAME)/release/moldura-display \
		$(TARGET_DIR)/usr/bin/moldura-display
	$(TARGET_STRIP) $(TARGET_DIR)/usr/bin/moldura-display
	$(INSTALL) -D -m 0755 $(@D)/target/$(RUSTC_TARGET_NAME)/release/moldura-web \
		$(TARGET_DIR)/usr/bin/moldura-web
	$(TARGET_STRIP) $(TARGET_DIR)/usr/bin/moldura-web
endef

$(eval $(cargo-package))
