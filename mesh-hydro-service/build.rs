//! Generates the embedded-mode dataflow for the mesh service.
//!
//! Embedded mode compiles the Hydro program into a plain Rust function, which `src/main.rs` drives on
//! its own thread. That is what lets the service be an ordinary long-running Rust binary: Hydro owns
//! the mesh state and the scheduling, and the host owns HTTP, metrics, and process lifecycle.

fn main() {
    hydro_build_utils::emit_nightly_configuration!();
    println!("cargo::rerun-if-changed=build.rs");

    use hydro_lang::location::Location;

    let mut flow = hydro_lang::compile::builder::FlowBuilder::new();
    let process = flow.process::<mesh_hydro::MeshApi>();

    mesh_hydro::mesh_service(process.embedded_input("heartbeats")).embedded_output("answers");

    let code = flow
        .with_process(&process, "mesh_api")
        .generate_embedded("mesh_hydro");

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
    std::fs::write(
        format!("{out_dir}/embedded.rs"),
        prettyplease::unparse(&code),
    )
    .expect("generated code is written");
}
