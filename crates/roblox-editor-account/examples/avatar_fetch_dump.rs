//! Prints the signed-in avatar-fetch reply (read-only).
fn main() {
    let c = roblox_editor_account::Client::open(roblox_editor_account::AccountConfig::load().unwrap()).unwrap();
    let (st, t) = c.session.get(&roblox_editor_account::avatar::avatar_fetch_url(0, c.user_id())).unwrap();
    println!("{st} {t}");
}
