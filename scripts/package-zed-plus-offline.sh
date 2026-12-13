#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="/Users/andrew/workspace/better_zed/zed-multirepo"
cd "$REPO_ROOT"

export CARGO_HOME="/Users/andrew/.cargo"
export RUSTUP_HOME="/Users/andrew/.rustup"
export PATH="/Users/andrew/.cargo/bin:/opt/homebrew/bin:$PATH"
export CARGO_PROFILE_RELEASE_DEBUG=0
export MACOSX_DEPLOYMENT_TARGET=12.0
export CXXFLAGS="-stdlib=libc++"
export ZED_BUNDLE=true
export CARGO_BUNDLE_SKIP_BUILD=true

TARGET_TRIPLE="aarch64-apple-darwin"
RELEASE_DIR="target/${TARGET_TRIPLE}/release"

if [[ ! -f "${RELEASE_DIR}/zed" || ! -f "${RELEASE_DIR}/cli" ]]; then
  echo "Building release binaries offline..."
  cargo build --offline --release --target "${TARGET_TRIPLE}" --package zed --package cli
fi

echo "Bundling Zed.app..."
pushd crates/zed >/dev/null
channel=$(<RELEASE_CHANNEL)
export ZED_RELEASE_CHANNEL="${channel}"
cp Cargo.toml Cargo.toml.backup
trap 'if [[ -f "${REPO_ROOT}/crates/zed/Cargo.toml.backup" ]]; then mv "${REPO_ROOT}/crates/zed/Cargo.toml.backup" "${REPO_ROOT}/crates/zed/Cargo.toml"; fi' EXIT
sed -i.sedtmp "s/package.metadata.bundle-${channel}/package.metadata.bundle/" Cargo.toml
rm -f Cargo.toml.sedtmp

APP_BUNDLE=$(cargo bundle --release --target "${TARGET_TRIPLE}" --select-workspace-root | xargs)

mv Cargo.toml.backup Cargo.toml
trap - EXIT
popd >/dev/null

OUT_APP="${REPO_ROOT}/dist/Zed+.app"
mkdir -p "${REPO_ROOT}/dist"
rm -rf "${OUT_APP}"
cp -R "${APP_BUNDLE}" "${OUT_APP}"

# Copy freshly built release binaries
cp "${RELEASE_DIR}/zed" "${OUT_APP}/Contents/MacOS/zed"
cp "${RELEASE_DIR}/cli" "${OUT_APP}/Contents/MacOS/cli"

# Reuse bundled git binary offline if available
EXISTING_GIT="${RELEASE_DIR}/dmg/Zed.app/Contents/MacOS/git"
if [[ -f "${EXISTING_GIT}" ]]; then
  cp "${EXISTING_GIT}" "${OUT_APP}/Contents/MacOS/git"
fi

# Copy Document.icns
if [[ -f "crates/zed/resources/Document.icns" ]]; then
  cp "crates/zed/resources/Document.icns" "${OUT_APP}/Contents/Resources/Document.icns"
fi

# Strip debug symbols
strip -x "${OUT_APP}/Contents/MacOS/zed" "${OUT_APP}/Contents/MacOS/cli" || true

# Set bundle name and display name to Zed+ (macOS menu bar reads CFBundleName)
/usr/libexec/PlistBuddy -c "Set :CFBundleName Zed+" "${OUT_APP}/Contents/Info.plist" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :CFBundleName string Zed+" "${OUT_APP}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleDisplayName Zed+" "${OUT_APP}/Contents/Info.plist" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :CFBundleDisplayName string Zed+" "${OUT_APP}/Contents/Info.plist"

# Ad-hoc sign with entitlements (excluding associated-domains) and verify
if [[ -f "crates/zed/resources/zed.entitlements" ]]; then
  sed '/com.apple.developer.associated-domains/,+1d' crates/zed/resources/zed.entitlements > "${OUT_APP}/Contents/Resources/zed.entitlements"
  codesign --force --deep --entitlements "${OUT_APP}/Contents/Resources/zed.entitlements" --sign - "${OUT_APP}"
else
  codesign --force --deep --sign - "${OUT_APP}"
fi
codesign --verify --deep --strict "${OUT_APP}"

echo "Successfully packaged and signed: ${OUT_APP}"
ls -lh "${OUT_APP}/Contents/MacOS/"
