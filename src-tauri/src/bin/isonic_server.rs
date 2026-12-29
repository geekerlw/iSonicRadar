//! Headless Rust engine + WebSocket + CoreAudio/WASAPI 7.1->2.0 bridge server.
//! Run alongside `npm run dev` on macOS for fast React UI iteration without relaunching Tauri.

fn main() {
    isonic_radar_lib::run_headless_server();
}
