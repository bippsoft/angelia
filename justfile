# Common entry points for the repository. Each recipe delegates to the
# justfiles in `crates/`, `apps/` and `nix/`, which also run on their own from
# their directories. Run `just` to list the recipes of every sub-tree.

# Rust workspace recipes.
mod crates

# Web client and pnpm workspace recipes.
mod apps

# Flake recipes.
mod nix

# List every recipe, including those in the sub-tree justfiles.
default:
    @{{ just_executable() }} --justfile {{ justfile() }} --list --list-submodules

# Run every flake check, which is what CI runs.
check: nix::check

# Format the whole tree with treefmt.
fmt: nix::fmt

# Build the Rust workspace and the web client.
build: crates::build apps::build

# Start the Vite dev server for the web client.
dev: apps::dev

# Regenerate the JSON Schema and TypeScript types from `angelia-protocol`, and
# the Codex App Server schema and Rust types from the pinned `codex`.
codegen: crates::codegen
