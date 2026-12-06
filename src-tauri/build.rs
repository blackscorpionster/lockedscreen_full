fn main() {
    println!("cargo:rerun-if-changed=.env");
    println!("cargo:rerun-if-env-changed=SLACK_CLIENT_ID");
    if std::env::var_os("SLACK_CLIENT_ID").is_none() {
        if let Some(id) = read_dotenv("SLACK_CLIENT_ID") {
            println!("cargo:rustc-env=SLACK_CLIENT_ID={id}");
        }
    }
    tauri_build::build()
}

fn read_dotenv(key: &str) -> Option<String> {
    let contents = std::fs::read_to_string(".env").ok()?;
    contents.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        let v = v.trim().trim_matches('"');
        (k.trim() == key && !v.is_empty()).then(|| v.to_string())
    })
}
