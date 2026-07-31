use mas::{cli, shared};

fn main() -> anyhow::Result<()> {
    shared::trace::logging::init();
    cli::run()
}
