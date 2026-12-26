fn main() {
    if let Err(error) = worker_main() {
        eprintln!("clevis-worker: {error}");
        std::process::exit(1);
    }
}

fn worker_main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut socket: Option<String> = None;
    let mut group: Option<String> = None;
    let mut worker_id: Option<String> = None;
    let mut token: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = Some(args.get(index).ok_or("--socket requires a path")?.clone());
            }
            "--group" => {
                index += 1;
                group = Some(args.get(index).ok_or("--group requires an id")?.clone());
            }
            "--worker-id" => {
                index += 1;
                worker_id = Some(
                    args.get(index)
                        .ok_or("--worker-id requires a value")?
                        .clone(),
                );
            }
            "--token" => {
                index += 1;
                token = Some(args.get(index).ok_or("--token requires a value")?.clone());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let socket = socket.ok_or("clevis-worker requires --socket")?;
    let group = group.ok_or("clevis-worker requires --group")?;
    let token = token.ok_or("clevis-worker requires --token")?;
    let worker_id = worker_id.unwrap_or_else(|| {
        format!(
            "{}-{}-{}",
            group,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        )
    });
    clevis_worker::run(&socket, &group, &worker_id, &token)
}
