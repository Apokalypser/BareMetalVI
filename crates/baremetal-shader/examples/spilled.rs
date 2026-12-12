//! Lists the containers in a folder whose programs are spilled (the title's BVH builder): `spilled <dir>`.
fn main() {
    let dir = std::env::args().nth(1).expect("a folder");
    for e in std::fs::read_dir(dir).expect("readable") {
        let p = e.unwrap().path();
        let Ok(bytes) = std::fs::read(&p) else { continue };
        let Ok(c) = baremetal_shader::Container::parse(&bytes) else { continue };
        let Some(part) = c.part(baremetal_shader::FourCC::DXIL).or(c.part(baremetal_shader::FourCC::ACCC)) else { continue };
        let Ok(progs) = baremetal_shader::native_programs(part.data) else { continue };
        if progs.iter().any(|p| p.is_spilled()) {
            println!("{}", p.file_name().unwrap().to_string_lossy());
        }
    }
}
