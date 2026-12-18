// QA executable only. It records the arguments and never installs anything.
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    std::fs::write("installer-ran.txt", args.join("\n")).unwrap();
}
