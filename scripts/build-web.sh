#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
dest="$root/crates/aih-server/web-dist"
mkdir -p "$dest"
find "$dest" -mindepth 1 ! -name .gitkeep -delete

if command -v dx >/dev/null 2>&1 && dx --version >/dev/null 2>&1; then
    cd "$root/crates/aih-ui"
    dx build --platform web --release --features web
    source_dir="$root/target/dx/aih-ui/release/web/public"
    test -f "$source_dir/index.html"
    cp -R "$source_dir"/. "$dest/"
else
    cd "$root"
    cargo build -p aih-ui --features web --target wasm32-unknown-unknown --release
    mkdir -p "$dest/assets"
    wasm-bindgen \
        --target web \
        --no-typescript \
        --out-dir "$dest/assets" \
        --out-name aih-ui \
        "$root/target/wasm32-unknown-unknown/release/aih-ui.wasm"
    cp "$root/crates/aih-ui/assets/app-icon.png" "$dest/assets/app-icon.png"
    cat > "$dest/index.html" <<'HTML'
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>aiHarness (aih)</title>
  <link rel="icon" type="image/png" href="/assets/app-icon.png" />
  <style>html,body,#main{margin:0;padding:0;height:100%;background:#0b0f17;color:#e5e7eb;}</style>
</head>
<body>
  <div id="main"></div>
  <script type="module">
    import init from "/assets/aih-ui.js";
    init("/assets/aih-ui_bg.wasm");
  </script>
</body>
</html>
HTML
fi

cd "$root"
cargo build --release -p aih-cli
