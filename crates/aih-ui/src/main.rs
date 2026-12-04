fn main() {
    #[cfg(any(feature = "web", feature = "desktop"))]
    dioxus::launch(aih_ui::App);

    #[cfg(not(any(feature = "web", feature = "desktop")))]
    eprintln!("Build aih-ui with --features web or --features desktop");
}
