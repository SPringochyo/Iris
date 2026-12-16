fn main() {
    println!("cargo:rerun-if-changed=iris.rc");
    println!("cargo:rerun-if-changed=packaging/iris.ico");
    embed_resource::compile("iris.rc", embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed Windows icon resource");
}
