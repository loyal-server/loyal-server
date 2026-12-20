# Commands that manage this repo. Run `make` to list them.
#
# Variables:  PORT, ADMIN_PORT   ports of `make dev-orders`
#             SECONDS_PER_TARGET  how long `make fuzz` runs each target
#             TARGET             one fuzz target, for `make fuzz`
#             ARGS               extra arguments for `make cli`

CLI := cargo run --bin loyal-server --
ORDERS := examples/orders
PORT ?= 3000
ADMIN_PORT ?= 3001
SECONDS_PER_TARGET ?= 60

.DEFAULT_GOAL := help
.PHONY: help build release fmt fmt-check lint test check ci clean cli \
        dev-orders dev-orders-reset check-orders test-orders screenshot-orders \
        build-orders \
        fuzz fuzz-list

help: ## List the commands
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  \033[1m%-18s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)

## Build and check the repo

build: ## Build every crate (debug). The CLI finds its runtimes in target/debug
	cargo build --workspace

release: ## Build every crate (release)
	cargo build --workspace --release

fmt: ## Format the code
	cargo fmt --all

fmt-check: ## Check the formatting
	cargo fmt --all --check

lint: ## Run clippy, with warnings as errors
	cargo clippy --workspace --all-targets --locked -- -D warnings

test: ## Run the Rust tests
	cargo test --workspace --locked

ci: fmt-check lint test ## Formatting, lints and all tests, as on pull requests

clean: ## Delete build output
	cargo clean

## The loyal-server CLI

cli: build ## Run the CLI with ARGS, such as: make cli ARGS="--help"
	$(CLI) $(ARGS)

## The example app, examples/orders

dev-orders: build ## Start the orders example, updating on every save
	$(CLI) dev $(ORDERS) --port $(PORT) --admin-port $(ADMIN_PORT)

dev-orders-reset: build ## Start the orders example with a new database (deletes the old one)
	$(CLI) dev $(ORDERS) --port $(PORT) --admin-port $(ADMIN_PORT) --reset

check-orders: build ## Look for mistakes in the orders example
	$(CLI) check $(ORDERS)

test-orders: build ## Run the orders example's tests
	$(CLI) test $(ORDERS)

screenshot-orders: build ## Take the pictures of the orders example for the dashboard (needs Chrome)
	$(CLI) screenshot $(ORDERS)

build-orders: build ## Build the orders example into one executable, in its dist/
	$(CLI) build $(ORDERS)

## Fuzzing (needs cargo-fuzz and a nightly toolchain)

fuzz-list: ## List the fuzz targets
	cd fuzz && cargo fuzz list

fuzz: ## Fuzz all targets, or TARGET, for SECONDS_PER_TARGET each
	fuzz/run.sh $(SECONDS_PER_TARGET) $(TARGET)
