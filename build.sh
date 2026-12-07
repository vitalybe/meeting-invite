#!/usr/bin/env bash
# Build meeting-invite and install it at scripts/meeting-invite/bin/meeting-invite
# (gitignored; ~/hq/bin/meeting-invite symlinks to it). Run after changing src/.
set -euo pipefail
dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cargo build --release --manifest-path "$dir/Cargo.toml"
mkdir -p "$dir/bin"
# copy + rename rather than overwrite: a running instance keeps its old inode
cp "$dir/target/release/meeting-invite" "$dir/bin/.meeting-invite.new"
mv "$dir/bin/.meeting-invite.new" "$dir/bin/meeting-invite"
