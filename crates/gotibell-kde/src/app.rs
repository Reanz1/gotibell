//! Bridge to the C++ start-up code.

#[cxx::bridge(namespace = "gotibell")]
pub mod ffi {
    unsafe extern "C++" {
        include!("app.h");

        fn run(app_id: &str, version: &str, main_qml: &str) -> i32;
        fn quit();
        #[cxx_name = "setActivationToken"]
        fn set_activation_token(token: &str);
        #[cxx_name = "trustCertificate"]
        fn trust_certificate(url: &str, fingerprint: &str);
        #[cxx_name = "openUrl"]
        fn open_url(url: &str, activation_token: &str);
    }
}
