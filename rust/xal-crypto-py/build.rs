use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-env-changed=XAL_MASTER_KID");
    println!("cargo:rerun-if-env-changed=XAL_MASTER_PK_B64");
    println!("cargo:rerun-if-env-changed=XAL_SIGN_KID");
    println!("cargo:rerun-if-env-changed=XAL_SIGN_PK_B64");

    let is_production = env::var("CARGO_FEATURE_PRODUCTION").is_ok();

    let master_kid = env::var("XAL_MASTER_KID").unwrap_or_default();
    let master_pk = env::var("XAL_MASTER_PK_B64").unwrap_or_default();
    let sign_kid = env::var("XAL_SIGN_KID").unwrap_or_default();
    let sign_pk = env::var("XAL_SIGN_PK_B64").unwrap_or_default();

    if is_production {
        if master_kid.trim().is_empty()
            || master_pk.trim().is_empty()
            || sign_kid.trim().is_empty()
            || sign_pk.trim().is_empty()
        {
            panic!(
                "Production build requires XAL_MASTER_KID, XAL_MASTER_PK_B64, \
                 XAL_SIGN_KID, and XAL_SIGN_PK_B64 environment variables"
            );
        }
    }

    let final_master_kid = if master_kid.trim().is_empty() {
        "dev-master".to_string()
    } else {
        master_kid.trim().to_string()
    };
    let final_sign_kid = if sign_kid.trim().is_empty() {
        "dev-sign".to_string()
    } else {
        sign_kid.trim().to_string()
    };

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR missing");
    let dest = Path::new(&out_dir).join("embedded_keys.rs");
    let code = format!(
        "pub const IS_PRODUCTION_BUILD: bool = {};\n\
         pub const EMBEDDED_MASTER_KID: &str = {:?};\n\
         pub const EMBEDDED_MASTER_PK_B64: &str = {:?};\n\
         pub const EMBEDDED_SIGN_KID: &str = {:?};\n\
         pub const EMBEDDED_SIGN_PK_B64: &str = {:?};\n",
        is_production,
        final_master_kid,
        master_pk.trim(),
        final_sign_kid,
        sign_pk.trim(),
    );
    fs::write(&dest, code).expect("failed to write embedded_keys.rs");
}
