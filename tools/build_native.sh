#!/bin/sh
set -eu

root="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
output="${1:?Usage: tools/build_native.sh NEW_OUTPUT_DIR}"
[ "$#" -eq 1 ] || { echo 'Expected one output directory' >&2; exit 1; }
[ ! -e "$output" ] || { echo "Output already exists: $output" >&2; exit 1; }
case "$output" in /*) ;; *) output="$PWD/$output" ;; esac
build="${THS_NATIVE_BUILD_DIR:-$root/target/native-build}"
prebuilt="${THS_NATIVE_PREBUILT_DIR:-$build/prebuilt}"
mkdir -p "$build/bin"
pin() {
  node --input-type=commonjs -e 'const fs=require("node:fs"); console.log(JSON.parse(fs.readFileSync(process.argv[1], "utf8"))[process.argv[2]]);' "$root/native/runtime.json" "$1"
}
checkout() {
  name="$1"
  repository="$(pin "${name}_repository")"
  commit="$(pin "${name}_commit")"
  directory="$build/$name"
  if [ ! -e "$directory" ]; then
    git init "$directory"
    git -C "$directory" remote add origin "$repository"
    git -C "$directory" fetch --depth 1 origin "$commit"
    git -C "$directory" checkout --detach FETCH_HEAD
  fi
  [ "$(git -C "$directory" rev-parse HEAD)" = "$commit" ] || { echo "$name build checkout has the wrong commit" >&2; exit 1; }
  [ -z "$(git -C "$directory" status --porcelain)" ] || { echo "$name build checkout has local modifications" >&2; exit 1; }
}

zakura_commit="$(pin zakura_commit)"
zakura_cached="$prebuilt/zakura-$zakura_commit/zakurad"
if [ -x "$zakura_cached" ]; then
  echo "Reusing cached zakurad for commit $zakura_commit"
else
  checkout zakura
  (
    cd "$build/zakura"
    CARGO_PROFILE_RELEASE_DEBUG=false cargo +1.98.0 build --locked --release --target-dir "$build/zakura/target" -p zakura --bin zakurad --features internal-miner
  )
  mkdir -p "$(dirname "$zakura_cached")"
  cp "$build/zakura/target/release/zakurad" "$zakura_cached"
  chmod 755 "$zakura_cached"
fi
cp "$zakura_cached" "$build/bin/zakurad"

lightwalletd_commit="$(pin lightwalletd_commit)"
lightwalletd_cached="$prebuilt/lightwalletd-$lightwalletd_commit/lightwalletd"
if [ -x "$lightwalletd_cached" ]; then
  echo "Reusing cached lightwalletd for commit $lightwalletd_commit"
else
  checkout lightwalletd
  mkdir -p "$(dirname "$lightwalletd_cached")"
  (
    cd "$build/lightwalletd"
    CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o "$lightwalletd_cached" ./
  )
  chmod 755 "$lightwalletd_cached"
fi
cp "$lightwalletd_cached" "$build/bin/lightwalletd"

(
  cd "$root"
  if [ -n "${THS_CARGO_TARGET:-}" ]; then
    cargo +1.98.0 build --locked --release --target-dir "$root/target" --target "$THS_CARGO_TARGET" -p ths-server
  else
    cargo +1.98.0 build --locked --release --target-dir "$root/target" -p ths-server
  fi
)
if [ -n "${THS_CARGO_TARGET:-}" ]; then
  cp "$root/target/$THS_CARGO_TARGET/release/ths-server" "$build/bin/ths-server"
else
  cp "$root/target/release/ths-server" "$build/bin/ths-server"
fi

if [ -n "${THS_WEB_DIST:-}" ]; then
  [ -r "$THS_WEB_DIST/index.html" ] || { echo "Prebuilt web directory missing index.html: $THS_WEB_DIST" >&2; exit 1; }
  web_dist="$THS_WEB_DIST"
else
  (
    cd "$root"
    npm ci --prefix web
    npm run build --prefix web
  )
  web_dist="$root/web/dist"
fi

node "$root/tools/package_native.mjs" "$build/bin" "$web_dist" "$output"
