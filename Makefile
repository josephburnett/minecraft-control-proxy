# mcbridge: common tasks. `make help` lists them.

# cargo from PATH, or rustup's default location when the shell profile does not add it.
CARGO   := $(or $(shell command -v cargo 2>/dev/null),$(HOME)/.cargo/bin/cargo)
BIN     := target/release/mcbridge
CONFIG  := mcbridge.json
SOURCES := $(shell find crates -name '*.rs' -o -name Cargo.toml -o -path '*/data/*' -type f) Cargo.toml Cargo.lock

# Editions used by the config (java, bedrock), so sign-in only asks for what is needed.
EDITIONS = $(shell grep -o '"edition"[^,}]*' $(CONFIG) | grep -o 'java\|bedrock' | sort -u)

.DEFAULT_GOAL := help
.PHONY: help run build auth test lint clean

help: ## Show this list
	@grep -hE '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  make %-10s %s\n", $$1, $$2}'

run: build auth ## Build, sign in if needed, then run the proxy in this terminal (Ctrl-C to stop)
	$(BIN) serve --config $(CONFIG)

build: $(BIN) ## Build the release binary

$(BIN): $(SOURCES)
	$(CARGO) build --release
	@touch $(BIN)

$(CONFIG):
	@echo "$(CONFIG) is missing: copy mcbridge.example.json to $(CONFIG) and edit it."; exit 1

# Sign in to Microsoft for each edition in the config; silent when the tokens are cached.
auth: $(BIN) $(CONFIG)
	@for e in $(EDITIONS); do $(BIN) --config $(CONFIG) auth $$e || exit 1; done

test: ## Unit and loopback tests
	$(CARGO) test --workspace

lint: ## Clippy with warnings as errors, and a format check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	$(CARGO) fmt --check

clean: ## Remove build output
	$(CARGO) clean
