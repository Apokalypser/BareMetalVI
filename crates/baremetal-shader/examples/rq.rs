//! Writes the ray-query probe program (`emit::ray_query_probe`) to the given path.
fn main() {
    let path = std::env::args().nth(1).expect("an output path");
    std::fs::write(path, baremetal_shader::emit::ray_query_probe(0)).expect("writable");
}
