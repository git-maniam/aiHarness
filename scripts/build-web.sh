#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root/crates/aih-ui"
dx build --platform web --release --features web
source_dir="$root/target/dx/aih-ui/release/web/public"
test -f "$source_dir/index.html"
mkdir -p "$root/crates/aih-server/web-dist"
find "$root/crates/aih-server/web-dist" -mindepth 1 ! -name .gitkeep -delete
cp -R "$source_dir"/. "$root/crates/aih-server/web-dist/"
cd "$root"
cargo build --release -p aih-cli
