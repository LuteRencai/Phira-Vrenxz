fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // icon.ico 变了也要重新跑：embed_resource 只盯 icon.rc
        println!("cargo:rerun-if-changed=icon.ico");
        println!("cargo:rerun-if-changed=icon.rc");
        embed_resource::compile("icon.rc", embed_resource::NONE);
    }
}
