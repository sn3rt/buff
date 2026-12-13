mod capture;
mod color;
mod config;
mod grid;

fn main() {
    let _ = config::load_config(None);
    let _ = capture::TermEnv::from_process();
    let _ = grid::parse_vt("", 0, 0, color::Rgb::WHITE, color::Rgb::BLACK, &color::AnsiPalette::default());
}
