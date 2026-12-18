fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");

    #[cfg(target_os = "windows")]
    {
        let out_dir = std::env::var("OUT_DIR").unwrap();
        let res_obj = format!("{}/app_icon.o", out_dir);

        let status = std::process::Command::new("windres")
            .args(["assets/app.rc", "-O", "coff", "-o", &res_obj])
            .status();

        if let Ok(st) = status {
            if st.success() {
                println!("cargo:rustc-link-arg={}", res_obj);
            }
        }
    }
}
