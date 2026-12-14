fn main() {
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=translations");
    println!("cargo:rerun-if-changed={}", fast_markdown_slint::UI_DIR);
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        // The shared code editor's `.slint` files, as `@code-edit/...`.
        .with_library_paths(
            [
                ("code-edit".to_string(), code_edit_slint::UI_DIR.into()),
                ("fast-markdown".to_string(), fast_markdown_slint::UI_DIR.into()),
            ]
            .into(),
        );
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
}
