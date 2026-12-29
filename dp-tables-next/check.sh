#!/bin/bash
# The `crate` check of the runbook.
set -e
cd "$(dirname "$0")/.."
crate=dp-tables-next
cargo fmt -p $crate -- --check
cargo clippy -p $crate --all-targets -- -Dwarnings
cargo clippy -p $crate --config .cargo/config_wasm.toml -- -Dwarnings
cargo test -p $crate --all-targets
for example in hello durability horizon contour sweep; do
    cargo run -q -p $crate --example $example
done
# The crate must not use the words of the game.
if grep -rniwE 'cp|durability|progress|quality|crafts?|macros?|effects?|buffs?|recipes?|prices?' $crate/src; then
    exit 1
fi
