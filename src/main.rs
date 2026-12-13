mod color;
mod config;

fn main() {
    let _ = config::load_config(None);
}
