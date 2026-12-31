//! Compile once per build, never during desktop startup.
use windows::{core::PCSTR, Win32::Graphics::Direct3D::Fxc::D3DCompile};
fn main() {
    println!("cargo:rerun-if-changed=src/liquid.hlsl");
    let src = include_bytes!("src/liquid.hlsl");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (name, entry, target) in [("glass.vs", c"VSMain", c"vs_5_0"), ("glass.ps", c"PSMain", c"ps_5_0")] {
        let (mut code, mut errors) = (None, None);
        unsafe {
            if let Err(e) = D3DCompile(src.as_ptr().cast(), src.len(), None, None, None, PCSTR(entry.as_ptr().cast()), PCSTR(target.as_ptr().cast()), 0, 0, &mut code, Some(&mut errors)) {
                if let Some(b) = errors {
                    panic!("{}", String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize())));
                }
                panic!("{e}");
            }
            let b = code.unwrap();
            std::fs::write(out.join(name), std::slice::from_raw_parts::<u8>(b.GetBufferPointer().cast(), b.GetBufferSize())).unwrap();
        }
    }
}
