# chargedeck
#
# The version lives in Cargo.toml and nowhere else. The app picks it up from
# here, so there is one number to change for a release rather than three that
# drift apart.
# bash, for `set -o pipefail`. Without it a build piped into a filter reports
# the exit status of the filter, so a failed build looks like a clean one and
# the install step ships whatever was built last time.
SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c

VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP     := widget/build/Build/Products/Release/Chargedeck.app
CONFIG  ?= Release

.DEFAULT_GOAL := help

.PHONY: help
help:  ## Show this help
	@echo "chargedeck $(VERSION)"
	@echo
	@grep -E '^[a-z-]+:.*?## .*$$' $(MAKEFILE_LIST) \
		| awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-12s\033[0m %s\n", $$1, $$2}'

.PHONY: check
check: fmt lint test  ## Format, lint and test everything

.PHONY: test
test:  ## Run the test suite. No hardware needed.
	cargo test --workspace

.PHONY: lint
lint:  ## Clippy, warnings treated as the errors they are
	cargo clippy --all-targets -- -D warnings

.PHONY: fmt
fmt:  ## Format the Rust sources
	cargo fmt --all

.PHONY: cli
cli:  ## Build the command line tool
	cargo build --release
	@echo "built target/release/chargedeck"

.PHONY: app
app: cli  ## Build Chargedeck.app, the menu bar app and widget
	cd widget && xcodegen generate
	cd widget && xcodebuild \
		-project Chargedeck.xcodeproj \
		-scheme Chargedeck \
		-configuration $(CONFIG) \
		-derivedDataPath build \
		-allowProvisioningUpdates \
		MARKETING_VERSION=$(VERSION) \
		build | grep -E 'error:|warning:|\*\* BUILD' \
		|| { echo "xcodebuild failed; the lines above are the reason"; exit 1; }
	@echo "built widget/build/Build/Products/$(CONFIG)/Chargedeck.app"

.PHONY: phone
phone:  ## Build the iOS companion for the simulator
	cd widget && xcodegen generate
	cd widget && xcodebuild \
		-project Chargedeck.xcodeproj \
		-scheme ChargedeckPhone \
		-configuration $(CONFIG) \
		-derivedDataPath build-ios \
		-destination 'generic/platform=iOS Simulator' \
		-allowProvisioningUpdates \
		MARKETING_VERSION=$(VERSION) \
		build | grep -E 'error:|warning:|\*\* BUILD' \
		|| { echo "xcodebuild failed; the lines above are the reason"; exit 1; }
	@echo "built the phone app. Run it on a device from Xcode: it needs a camera."

.PHONY: install
install: app  ## Build and install into /Applications, then launch it
	@pkill -f 'Chargedeck.app/Contents/MacOS/Chargedeck' 2>/dev/null || true
	@pkill -f 'chargedeck agent' 2>/dev/null || true
	@pkill -f 'ChargedeckWidget.appex' 2>/dev/null || true
	@sleep 2
	# Replace rather than merge. ditto copies over what is there and removes
	# nothing, so a Release build laid on top of an old Debug one leaves
	# stale files behind and breaks the bundle's signature, which then fails
	# to launch with a message about a sealed resource.
	rm -rf /Applications/Chargedeck.app
	ditto widget/build/Build/Products/$(CONFIG)/Chargedeck.app /Applications/Chargedeck.app
	codesign --verify --deep --strict /Applications/Chargedeck.app
	open /Applications/Chargedeck.app
	@echo
	@echo "Installed. Add the widget from the desktop: right click, Edit Widgets."

.PHONY: watch
watch: cli  ## Watch the charger in the terminal
	./target/release/chargedeck watch

.PHONY: clean
clean:  ## Remove build output
	cargo clean
	rm -rf widget/build widget/Chargedeck.xcodeproj widget/Agent/chargedeck
