mod capture;
mod color;
mod config;

fn main() {
    let _ = config::load_config(None);
    let _ = capture::TermEnv::from_process();
}
