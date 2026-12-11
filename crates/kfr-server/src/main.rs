#[tokio::main]
async fn main() -> anyhow::Result<()> {
    kfr_server::run().await
}
