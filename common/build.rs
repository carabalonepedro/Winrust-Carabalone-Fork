fn main() {
    println!("cargo:rerun-if-env-changed=WINRUST_FORK_VERSION");
}
