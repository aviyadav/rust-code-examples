# Convenience wrapper around cargo. The README documents the raw commands so
# nothing here is required.
CARGO ?= cargo

.PHONY: help build release run test test-release fmt lint bench bench-quick load examples clean

help:
	@echo "make build         debug build of all binaries"
	@echo "make release       optimised build (LTO, single codegen unit)"
	@echo "make run           run the service with default settings"
	@echo "make test          unit + integration tests (debug)"
	@echo "make test-release  same tests, optimised"
	@echo "make lint          clippy with warnings as errors + fmt check"
	@echo "make bench         in-process throughput suite"
	@echo "make bench-quick   5-iteration smoke pass of the suite"
	@echo "make load          HTTP load test against localhost:8080"
	@echo "make examples      build all five example programs"
	@echo "make clean         remove build artefacts"

build:
	$(CARGO) build --all-targets

release:
	$(CARGO) build --release --bins

run:
	$(CARGO) run --release --bin telemetryd

test:
	$(CARGO) test

test-release:
	$(CARGO) test --release

fmt:
	$(CARGO) fmt

lint:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets -- -D warnings

bench:
	$(CARGO) run --release --bin benchmark

bench-quick:
	$(CARGO) run --release --bin benchmark -- --quick

load:
	$(CARGO) run --release --bin tlbench -- --spawn --duration 10s --workers 8 --points 200 --verify

examples:
	$(CARGO) build --release --examples

clean:
	$(CARGO) clean
