//! Зв’язок із воркером без вікна — для локальної перевірки з `wrangler dev` (docs/RELAY.md).
//!
//!   cargo run -p mcp --example relay_headless -- ws://127.0.0.1:8787 <тека> [--allow-edit] [модель.3mf]
//!
//! `<тека>` — для секретів і завантажень; перший рядок виводу — адреса конектора, другий — токен.
//! Запускати з тимчасовим HOME: `slice_plate` бере рушій і профілі з оточення.

use std::sync::{Arc, Mutex};

use mcp::relay::{Address, Credentials, State};

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let allow_edit = args.iter().any(|a| a == "--allow-edit");
    args.retain(|a| a != "--allow-edit");
    let [relay, dir, model @ ..] = args.as_slice() else { anyhow::bail!("потрібні адреса воркера й тека") };
    let dir = std::path::Path::new(dir);
    let address = Address::parse(relay)?;
    let credentials = Credentials::load_or_create(&dir.join("mcp-relay.json"), &address)?;
    println!("{}\n{}", credentials.mcp_url(), credentials.client_token);
    let mut session = mcp::Session::new(allow_edit);
    if let Some(path) = model.first() {
        session.open_project(mcp::session::OpenArgs { path: path.clone() })?;
    }
    let link = mcp::relay::start(address, credentials, allow_edit, Arc::new(Mutex::new(session)), dir, || {})?;
    let mut last = None;
    loop {
        let state = link.state();
        if last.as_ref() != Some(&state) {
            eprintln!("{state:?}");
            if let State::Stopped(error) = &state {
                anyhow::bail!(error.clone());
            }
            last = Some(state);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
