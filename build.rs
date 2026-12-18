fn main() {
    println!("cargo:rerun-if-changed=assets/winotch.rc");
    println!("cargo:rerun-if-changed=assets/winotch.ico");
    let _ = embed_resource::compile("assets/winotch.rc", embed_resource::NONE);
}
