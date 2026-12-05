//! Print the Steamworks layout found in a game's steam_api(64).dll.
//!   cargo run -p runner --example layout -- ~/Games/Spacewar/steam_api.dll [Interface]
use runner::layout::extract;

fn main() -> anyhow::Result<()> {
    let mut a = std::env::args().skip(1);
    let path = a
        .next()
        .ok_or_else(|| anyhow::anyhow!("usage: layout <dll> [Interface]"))?;
    let want = a.next();
    if want.as_deref() == Some("--json") {
        let l = extract(std::path::Path::new(&path))?;
        let mut out = String::from("{");
        for (i, f) in l.ifaces.iter().enumerate() {
            out += &format!("{}\"{}\":{{", if i > 0 { "," } else { "" }, f.name);
            for (j, m) in f.methods.iter().enumerate() {
                out += &format!(
                    "{}\"{}\":[{},{},{}]",
                    if j > 0 { "," } else { "" },
                    m.name,
                    m.slot,
                    m.words,
                    m.sret as u8
                );
            }
            out += "}";
        }
        println!("{out}}}");
        return Ok(());
    }
    let l = extract(std::path::Path::new(&path))?;
    println!(
        "{}-bit, {} interfaces",
        if l.is64 { 64 } else { 32 },
        l.ifaces.len()
    );
    for f in &l.ifaces {
        if want.as_deref().is_some_and(|w| w != f.name) {
            continue;
        }
        println!(
            "{} ({} slots)",
            f.name,
            f.methods.last().map_or(0, |m| m.slot + 1)
        );
        if want.is_some() {
            for m in &f.methods {
                println!(
                    "  {:3} {:42} w={}{}",
                    m.slot,
                    m.name,
                    m.words,
                    if m.sret { " sret" } else { "" }
                );
            }
        }
    }
    Ok(())
}
