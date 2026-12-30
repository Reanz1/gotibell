use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    println!("cargo::rerun-if-changed=cpp/app.h");
    // GNU ld drops libraries that nothing before them uses, and cxx-qt lists Qt
    // before the C++ code in cpp/. Naming these again at the end fixes that.
    println!("cargo::rustc-link-arg-bins=-lQt6Widgets");
    println!("cargo::rustc-link-arg-bins=-lQt6Network");
    println!("cargo::rustc-link-arg-bins=-lQt6QuickControls2");
    // The QML files are plain resources. As `qml_files` they would be compiled
    // to C++ that uses Qt's private API, and each new Qt version would then need
    // a new build.
    CxxQtBuilder::new_qml_module(QmlModule::new("io.github.reanz1.gotibell"))
        .qrc_resources([
            "qml/Main.qml",
            "qml/PopupWindow.qml",
            "qml/ListWindow.qml",
            "qml/MessageList.qml",
            "qml/MessageDelegate.qml",
            "qml/SetupPage.qml",
            "qml/SettingsWindow.qml",
            "qml/ErrorBar.qml",
        ])
        .qt_module("Network")
        .qt_module("Widgets")
        .qt_module("QuickControls2")
        .include_dir("cpp")
        .files(["src/app.rs", "src/backend.rs"])
        .cpp_file("cpp/app.cpp")
        .build();
}
