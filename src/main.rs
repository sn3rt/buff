mod capture;
mod color;
mod config;
mod effect;
mod grid;

fn main() {
    let _ = config::load_config(None);
    let _ = capture::TermEnv::from_process();
    let g = grid::parse_vt(
        "",
        0,
        0,
        color::Rgb::WHITE,
        color::Rgb::BLACK,
        &color::AnsiPalette::default(),
    );
    let theme = effect::ResolvedTheme::from_config(&config::ColorsConfig::default(), None, None);
    let _ = effect::MatrixUpwardEffect::new(g, theme, &config::AnimationConfig::default(), 1);
}
