# mcbridge: common tasks. `make help` lists them.

# cargo from PATH, or rustup's default location when the shell profile does not add it.
CARGO   := $(or $(shell command -v cargo 2>/dev/null),$(HOME)/.cargo/bin/cargo)
BIN     := target/release/mcbridge
CONFIG  := mcbridge.json
COMPOSE := docker compose -f test/compose.yml
SOURCES := $(shell find crates -name '*.rs' -o -name Cargo.toml -o -path '*/data/*' -type f) Cargo.toml Cargo.lock

# Editions used by the config (java, bedrock), so sign-in only asks for what is needed.
EDITIONS = $(shell grep -o '"edition"[^,}]*' $(CONFIG) | grep -o 'java\|bedrock' | sort -u)

.DEFAULT_GOAL := help
.PHONY: help run build auth proxy ping test lint fmt check test-up test-down test-live clean

help: ## Show this list
	@grep -hE '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  make %-10s %s\n", $$1, $$2}'

run: build auth ## Build, sign in if needed, then start Claude Code with the proxy attached
	@echo "Starting Claude Code; it launches the proxy from .mcp.json. Then join the listen address in the game."
	claude

build: $(BIN) ## Build the release binary

$(BIN): $(SOURCES)
	$(CARGO) build --release
	@touch $(BIN)

$(CONFIG):
	@echo "$(CONFIG) is missing: copy mcbridge.example.json to $(CONFIG) and edit it."; exit 1

auth: $(BIN) $(CONFIG) ## Sign in to Microsoft for each edition in the config (silent when already cached)
	@for e in $(EDITIONS); do $(BIN) --config $(CONFIG) auth $$e || exit 1; done

proxy: build auth ## Run the proxy alone in this terminal, without Claude (Ctrl-C to stop)
	@echo "Proxy running; logs go to the file named in $(CONFIG). Ctrl-C to stop."
	$(BIN) serve --config $(CONFIG)

ping: $(BIN) $(CONFIG) ## Query the status of each Java upstream address in the config
	@grep -o '"address"[^,}]*' $(CONFIG) | cut -d'"' -f4 | while read a; do $(BIN) ping java $$a; done

test: ## Unit and loopback tests
	$(CARGO) test --workspace

lint: ## Clippy with warnings as errors, and a format check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	$(CARGO) fmt --check

fmt: ## Format the code
	$(CARGO) fmt

check: test lint ## Tests and lint

test-up: ## Start the offline test servers in Docker
	$(COMPOSE) up -d

test-down: ## Stop the offline test servers
	$(COMPOSE) stop

test-live: ## Integration tests against the Docker test servers (run `make test-up` first)
	MCBRIDGE_JAVA=127.0.0.1:25570 $(CARGO) test -p mcbridge-java live_ -- --ignored
	MCBRIDGE_BDS=127.0.0.1:19140 $(CARGO) test -p mcbridge-nethernet --test interop -- --ignored
	MCBRIDGE_BDS=127.0.0.1:19140 $(CARGO) test -p mcbridge-bedrock --test bds -- --ignored --test-threads 1

clean: ## Remove build output
	$(CARGO) clean
