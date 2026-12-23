#!/usr/bin/env bash
# Builds the web version of the Dioxus app into `distrib`.

set -euo pipefail
cd "$(dirname "$0")/.."

cp ./.cargo/config.toml ./.cargo/config.toml.backup
cp ./.cargo/config_wasm.toml ./.cargo/config.toml
trap "mv ./.cargo/config.toml.backup ./.cargo/config.toml" EXIT

trunk build --config raphael-gui/Trunk.toml --release "$@"
