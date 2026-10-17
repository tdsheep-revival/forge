# Every recorded check has one entry point here. Recipes appear with the
# command they check, so a recipe never runs before its command exists.

default: check

fmt:
    cargo +nightly fmt --all

fmt-check:
    cargo +nightly fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Only the Rust sources are checked for now; the Python pipeline keeps its own
# wording until the cutover commit removes it.
typos:
    typos crates

test:
    cargo test --workspace --locked

build:
    cargo build --workspace --locked

check: fmt-check lint typos test
