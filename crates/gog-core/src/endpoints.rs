/// Base URLs, without trailing slash. Tests point them at a local server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub auth: String,
    pub embed: String,
    /// The website, for data no API has.
    pub www: String,
    pub api: String,
    pub content: String,
    pub cdn: String,
    pub catalog: String,
    pub gamesdb: String,
    pub gameplay: String,
    pub cloud: String,
    pub remote_config: String,
    pub chat: String,
    pub users: String,
    pub presence: String,
    /// WebSocket for messages and other news.
    pub pusher: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        let s = str::to_owned;
        Self {
            auth: s("https://auth.gog.com"),
            embed: s("https://embed.gog.com"),
            www: s("https://www.gog.com"),
            api: s("https://api.gog.com"),
            content: s("https://content-system.gog.com"),
            cdn: s("https://gog-cdn-fastly.gog.com"),
            catalog: s("https://catalog.gog.com"),
            gamesdb: s("https://gamesdb.gog.com"),
            gameplay: s("https://gameplay.gog.com"),
            cloud: s("https://cloudstorage.gog.com"),
            remote_config: s("https://remote-config.gog.com"),
            chat: s("https://chat.gog.com"),
            users: s("https://users.gog.com"),
            presence: s("https://presence.gog.com"),
            pusher: s("https://notifications-pusher.gog.com"),
        }
    }
}

impl Endpoints {
    /// Every service behind one address, separated by its first path segment.
    pub fn single(base: &str) -> Self {
        let p = |name: &str| format!("{base}/{name}");
        Self {
            auth: p("auth"),
            embed: p("embed"),
            www: p("www"),
            api: p("api"),
            content: p("content"),
            cdn: p("cdn"),
            catalog: p("catalog"),
            gamesdb: p("gamesdb"),
            gameplay: p("gameplay"),
            cloud: p("cloud"),
            remote_config: p("remote-config"),
            chat: p("chat"),
            users: p("users"),
            presence: p("presence"),
            pusher: p("pusher"),
        }
    }
}
