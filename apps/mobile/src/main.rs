use std::env;
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let root_dir = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    mumeum_mobile::run(root_dir)
}
