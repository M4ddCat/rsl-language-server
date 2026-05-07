fn main() {
    let src_dir = std::path::Path::new("src");

    if !src_dir.join("parser.c").exists() {
        panic!("ОШИБКА: Файл src/parser.c не найден. Скопируй его в папку src проекта!");
    }

    let mut build = cc::Build::new();
    
    build.include(src_dir)
        .file(src_dir.join("parser.c"))
        .warnings(false);

    if std::env::var("TARGET").map(|t| t.contains("msvc")).unwrap_or(false) {
        build.flag("/std:c11");
    }

    build.compile("tree-sitter-rsl");

    println!("cargo:rerun-if-changed=src/parser.c");
}