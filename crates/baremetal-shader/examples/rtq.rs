//! Translates a compute container with native ray tracing on (as the native host does) and says
//! whether a walk became a ray query; writes the DXIL to the second argument if given.
fn main() {
    let mut args = std::env::args().skip(1);
    let container = std::fs::read(args.next().expect("a container")).expect("readable");
    let options = baremetal_shader::emit::Options {
        wave32_host: true,
        zero_copy_memory: true,
        sampler_words: true,
        native_rt: true,
        ..Default::default()
    };
    match baremetal_shader::emit::translate_with(&container, options) {
        Ok(s) => {
            println!("ok: rt_structures={} dxil={} bytes", s.rt_structures, s.dxil.len());
            if let Some(out) = args.next() {
                std::fs::write(out, &s.dxil).expect("writable");
            }
        }
        Err(e) => println!("refused: {e}"),
    }
}
