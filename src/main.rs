use mas::{cli, shared};

fn main() -> anyhow::Result<()> {
    shared::logger::logging::init();
    cli::run()
}
