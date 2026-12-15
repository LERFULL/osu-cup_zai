fn main() {
    tauri_build::build();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Tauri подключает манифест Common Controls v6 только к бинарнику.
        // Делаем тот же ресурс доступным тестовой сборке библиотеки.
        println!("cargo:rustc-link-search=native={}", std::env::var("OUT_DIR").unwrap());
    }
}
