mod relay;
#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("signal") {
        relay::run().await;
    } else {
        eprintln!(
            "Mac 客户端请运行 sh scripts/package-mac.sh，然后打开 target/release/SwiftLink.app。可选配对服务使用 swiftlink signal。"
        );
    }
}
