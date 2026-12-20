#!/usr/bin/env bash
# Build the project's website into target/site: the page in site/, the
# images it uses, and the themed API docs under api/. The pages workflow
# publishes the result; open target/site/index.html to preview it.
set -euo pipefail
cd "$(dirname "$0")/.."
out=target/site
rm -rf "$out"
mkdir -p "$out/assets"
cp site/index.html "$out/"
cp docs/assets/embercell-mark-64.png docs/assets/embercell-social-preview.jpg "$out/assets/"

# The API docs, themed through .cargo/config.toml, with a landing page that
# opens the core crate.
cargo doc --workspace --no-deps --quiet
cp -R target/doc "$out/api"
cat > "$out/api/index.html" <<'HTML'
<!DOCTYPE html>
<meta charset="utf-8">
<title>embercell API docs</title>
<meta http-equiv="refresh" content="0; url=embercell_core/index.html">
<a href="embercell_core/index.html">embercell_core</a>
HTML
touch "$out/.nojekyll"
echo "built $out ($(du -sh "$out" | cut -f1)); open $out/index.html to preview"
