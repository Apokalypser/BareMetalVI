//! M3b.4 diagnosis: one container translated with the view lookup off and on (mask 7):
//! `cargo run --release -p baremetal-shader --example lookup_one -- <container>...`.
fn main() {
    for path in std::env::args().skip(1) {
        let c = std::fs::read(&path).expect("readable");
        for mask in [0u8, 1, 2, 4, 7, 0x87, 0x47] {
            let o = baremetal_shader::emit::Options { wave32_host: true, zero_copy_memory: true, paired_waves: true, view_lookup: mask, ..Default::default() };
            let r = baremetal_shader::emit::translate_with(&c, o);
            // `LOOKUP_OUT=<dir>`: also writes each translation's DXIL container, to disassemble.
            if let (Ok(dir), Ok(h)) = (std::env::var("LOOKUP_OUT"), &r) {
                let name = std::path::Path::new(&path).file_name().expect("name").to_string_lossy();
                std::fs::write(format!("{dir}/{name}.{mask}.dxil"), &h.dxil).expect("writable");
            }
            println!("{path} mask {mask}: {}", match r { Ok(_) => "ok".to_string(), Err(e) => format!("{e}") });
        }
    }
}
