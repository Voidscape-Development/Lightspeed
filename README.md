# Lightspeed

HyperDrive rebuilt in Rust with GPUI and gpui-component. It's a drop-in replacement: same `user_data` (settings, player database), same layouts, same web pages and socket.io protocol.

## Build and run

```sh
cargo run --release -p hyperdrive
```

Run it from the repository root (or put the binary next to `assets/`, `layout/` and `stage_strike_app/build/`). On Linux, GPUI needs `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev`.

The web pages are at `http://<this computer>:5500`: the dashboard at `/dashboard`, reporting at `/report`, `/report-admin` and `/report-approval`.

## Tests

```sh
cargo test --workspace
```

## Releases

CI tests every push on Windows, macOS and Linux. Pushing a `v*` tag builds the three zips and publishes them as a release; running the Release workflow by hand builds them as artifacts only.
