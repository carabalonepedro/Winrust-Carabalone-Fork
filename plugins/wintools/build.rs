use std::{ffi::c_void, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=src/video.hlsl");
    println!("cargo:rerun-if-changed=cine.rc");
    embed_resource::compile_for("app.rc", ["wintools"], embed_resource::NONE).manifest_required().unwrap();
    embed_resource::compile_for("cine.rc", ["winrust-cine"], embed_resource::NONE).manifest_required().unwrap();
    shaders();
}

#[link(name = "d3dcompiler_47", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DCompile(
        code: *const c_void,
        len: usize,
        name: *const u8,
        defines: *const c_void,
        include: *const c_void,
        entry: *const u8,
        model: *const u8,
        flags: u32,
        effect_flags: u32,
        out: *mut *mut Blob,
        why: *mut *mut Blob,
    ) -> i32;
}

/// ID3DBlob.
#[repr(C)]
struct Blob {
    calls: *const Calls,
}
#[repr(C)]
struct Calls {
    unknown: [usize; 3],
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

/// The passes of the player, compiled here: on the user's computer that took half a second each time a film was opened.
fn shaders() {
    let code = std::fs::read("src/video.hlsl").unwrap();
    let dir = std::env::var("OUT_DIR").unwrap();
    let passes = ["copy", "ps_luma", "ps_flow", "ps_median", "ps_rest", "ps_between", "ps_final", "ps_fit", "ps_glass"];
    for (entry, model) in std::iter::once(("vs", "vs_5_0")).chain(passes.map(|p| (p, "ps_5_0"))) {
        let (from, to) = (format!("{entry}\0"), format!("{model}\0"));
        let (mut out, mut why) = (std::ptr::null_mut(), std::ptr::null_mut());
        let none = std::ptr::null();
        unsafe {
            let bytes = |b: *mut Blob| std::slice::from_raw_parts(((*(*b).calls).pointer)(b), ((*(*b).calls).size)(b));
            let r = D3DCompile(
                code.as_ptr().cast(),
                code.len(),
                std::ptr::null(),
                none,
                none,
                from.as_ptr(),
                to.as_ptr(),
                0,
                0,
                &mut out,
                &mut why,
            );
            if r < 0 || out.is_null() {
                let why = if why.is_null() { String::new() } else { String::from_utf8_lossy(bytes(why)).into_owned() };
                panic!("video.hlsl, {entry}: {r:#x} {why}");
            }
            std::fs::write(Path::new(&dir).join(format!("{entry}.cso")), bytes(out)).unwrap();
        }
    }
}
