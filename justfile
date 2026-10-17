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

# Convert the locally populated corpus into the delivered `framewright/` tree.
build-monsters:
    cargo run --release --locked -p tdsheep-forge -- build monsters

# Verify the delivered tree against its records, re-lock the tracked playground
# lock and mirror the delivery into the playground.
sync:
    cargo run --release --locked -p tdsheep-forge -- playground sync --update-lock --with-debug

# The reference oracle: renders one authored pose through Ruffle's player and
# compares renders. It is tooling, never a delivery step; see docs/ruffle.md.
oracle-capture +args:
    cargo run --release --locked -p framewright-reference -- capture {{args}}

oracle-compare +args:
    cargo run --release --locked -p framewright-reference -- compare {{args}}

check: fmt-check lint typos test
