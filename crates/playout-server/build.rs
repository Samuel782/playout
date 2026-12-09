//! Se la UI è compilata (`cd web && npm run build`), il server la incorpora nel binario.
//! Altrimenti `/` mostra come compilarla: così Rust compila anche senza Node.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ui_built)");
    println!("cargo::rerun-if-changed=../../web/dist");
    if std::path::Path::new("../../web/dist/index.html").exists() {
        println!("cargo::rustc-cfg=ui_built");
    }
}
