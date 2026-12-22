//! Account, library, store and social endpoints.

use std::collections::HashMap;

use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::auth::Auth;
use crate::endpoints::Endpoints;
use crate::error::{Error, Result};
use crate::models::*;
use crate::paths::Paths;
use crate::util::{clean, rich_text};
use crate::{auth, http};

#[derive(Clone)]
pub struct Api {
    pub http: reqwest::Client,
    pub endpoints: Endpoints,
    pub auth: Auth,
}

/// What the store page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoreSort {
    #[default]
    Trending,
    Bestselling,
    Newest,
    TopRated,
    Discount,
}

impl StoreSort {
    pub const ALL: [Self; 5] =
        [Self::Trending, Self::Bestselling, Self::Newest, Self::TopRated, Self::Discount];

    pub fn label(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::Bestselling => "Bestselling",
            Self::Newest => "New releases",
            Self::TopRated => "Top rated",
            Self::Discount => "On sale",
        }
    }

    fn order(self) -> &'static str {
        match self {
            Self::Trending => "desc:trending",
            Self::Bestselling => "desc:bestselling",
            Self::Newest => "desc:releaseDate",
            Self::TopRated => "desc:reviewsRating",
            Self::Discount => "desc:discount",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreQuery {
    pub search: String,
    pub sort: StoreSort,
    pub linux_only: bool,
    pub page: u32,
}

/// Country and currency for prices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locale {
    pub country: String,
    pub currency: String,
    /// Such as `en-US`.
    pub language: String,
}

impl Default for Locale {
    fn default() -> Self {
        Self { country: "US".into(), currency: "USD".into(), language: "en-US".into() }
    }
}

impl Api {
    pub fn new(paths: &Paths, endpoints: Endpoints) -> Result<Self> {
        let http = http::client()?;
        let auth = Auth::load(http.clone(), &endpoints, paths.auth());
        Ok(Self { http, endpoints, auth })
    }

    /// Request with the user's token. A 401 triggers one token refresh.
    pub async fn authed<T: DeserializeOwned>(
        &self,
        what: &str,
        build: impl Fn(&reqwest::Client) -> RequestBuilder,
    ) -> Result<T> {
        let token = self.auth.token().await?;
        let first = http::json(build(&self.http).bearer_auth(&token.access_token), what).await;
        match first {
            Err(Error::Http { status: 401, .. }) => {
                let token = self.auth.refresh().await?;
                http::json(build(&self.http).bearer_auth(&token.access_token), what).await
            }
            other => other,
        }
    }

    async fn get<T: DeserializeOwned>(&self, url: String, what: &str) -> Result<T> {
        http::json(self.http.get(url), what).await
    }

    // ---- account -------------------------------------------------------

    pub async fn user(&self) -> Result<User> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            country: Option<String>,
            selected_currency: Option<Currency>,
            #[serde(default)]
            is_logged_in: bool,
            user_id: Option<String>,
            username: Option<String>,
        }
        #[derive(Deserialize)]
        struct Currency {
            code: String,
        }
        let url = format!("{}/userData.json", self.endpoints.embed);
        let raw: Raw = self.authed("your profile", |c| c.get(&url)).await?;
        if !raw.is_logged_in {
            return Err(Error::LoginExpired);
        }
        Ok(User {
            id: raw.user_id.unwrap_or_default(),
            name: clean(&raw.username.unwrap_or_default()),
            country: raw.country.unwrap_or_else(|| "US".into()),
            currency: raw.selected_currency.map_or_else(|| "USD".into(), |c| c.code),
        })
    }

    /// Ids of everything the account owns, including DLC.
    pub async fn owned_ids(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Raw {
            owned: Vec<u64>,
        }
        let url = format!("{}/user/data/games", self.endpoints.embed);
        let raw: Raw = self.authed("your games", |c| c.get(&url)).await?;
        Ok(raw.owned.iter().map(u64::to_string).collect())
    }

    pub async fn library(&self) -> Result<Vec<Game>> {
        let mut games = Vec::new();
        for hidden in ["0", "1"] {
            let mut page = 1;
            loop {
                let raw = self.library_page(page, hidden).await?;
                let pages = raw.total_pages;
                games.extend(raw.products.into_iter().map(|p| p.into_game(hidden == "1")));
                if page >= pages {
                    break;
                }
                page += 1;
            }
        }
        games.sort_by_key(|g| g.title.to_lowercase());
        games.dedup_by(|a, b| a.id == b.id);
        Ok(games)
    }

    async fn library_page(&self, page: u32, hidden: &str) -> Result<LibraryPage> {
        let url = format!("{}/account/getFilteredProducts", self.endpoints.embed);
        let page = page.to_string();
        self.authed("your library", |c| {
            c.get(&url).query(&[
                ("mediaType", "1"),
                ("sortBy", "title"),
                ("hiddenFlag", hidden),
                ("page", page.as_str()),
            ])
        })
        .await
    }

    // ---- wishlist ------------------------------------------------------

    pub async fn wishlist_ids(&self) -> Result<Vec<String>> {
        self.wishlist_call("user/wishlist.json").await
    }

    /// Add or remove a product and return the new wishlist.
    pub async fn set_wishlisted(&self, id: &str, wanted: bool) -> Result<Vec<String>> {
        let action = if wanted { "add" } else { "remove" };
        self.wishlist_call(&format!("user/wishlist/{action}/{id}")).await
    }

    async fn wishlist_call(&self, path: &str) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Raw {
            // An empty list arrives as `[]`, otherwise it is an object.
            wishlist: Value,
        }
        let url = format!("{}/{path}", self.endpoints.embed);
        let raw: Raw = self.authed("your wishlist", |c| c.get(&url)).await?;
        Ok(raw
            .wishlist
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(_, v)| v.as_bool() == Some(true))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default())
    }

    // ---- store ---------------------------------------------------------

    pub async fn catalog(&self, query: &StoreQuery, locale: &Locale) -> Result<StorePage> {
        let page = query.page.max(1).to_string();
        let search = format!("like:{}", query.search.trim());
        let mut params = vec![
            ("limit", "48"),
            ("page", page.as_str()),
            ("productType", "in:game,pack,dlc,extras"),
            ("countryCode", locale.country.as_str()),
            ("currencyCode", locale.currency.as_str()),
            ("locale", locale.language.as_str()),
        ];
        let searching = !query.search.trim().is_empty();
        if searching {
            params.push(("query", search.as_str()));
        }
        // The default order is useless for a search, best matches come first.
        let by_match = searching && query.sort == StoreSort::Trending;
        params.push(("order", if by_match { "desc:score" } else { query.sort.order() }));
        if query.sort == StoreSort::Discount {
            params.push(("discounted", "eq:true"));
        }
        if query.linux_only {
            params.push(("systems", "in:linux"));
        }
        let url = format!("{}/v1/catalog", self.endpoints.catalog);
        let raw: CatalogPage = http::json(self.http.get(url).query(&params), "the store").await?;
        Ok(StorePage {
            items: raw.products.into_iter().map(CatalogProduct::into_item).collect(),
            page: query.page.max(1),
            pages: raw.pages,
            total: raw.product_count,
        })
    }

    /// Look products up by id, keeping the order of `ids`.
    pub async fn products(&self, ids: &[String], locale: &Locale) -> Result<Vec<StoreItem>> {
        let mut items = Vec::new();
        for chunk in ids.chunks(50) {
            let url = format!("{}/products?ids={}", self.endpoints.api, chunk.join(","));
            let raw: Vec<Product> = self.get(url, "product data").await?;
            let mut found: HashMap<String, Product> =
                raw.into_iter().map(|p| (p.id.clone(), p)).collect();
            let wanted: Vec<Product> = chunk.iter().filter_map(|id| found.remove(id)).collect();
            let mut tasks = Vec::new();
            for p in wanted {
                tasks.push(async move {
                    let price = self.price(&p.id, locale).await.ok().flatten();
                    p.into_item(price)
                });
            }
            items.extend(futures::future::join_all(tasks).await);
        }
        Ok(items)
    }

    pub async fn price(&self, id: &str, locale: &Locale) -> Result<Option<Price>> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(rename = "_embedded")]
            embedded: Embedded,
        }
        #[derive(Deserialize)]
        struct Embedded {
            prices: Vec<Entry>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Entry {
            currency: Currency,
            base_price: String,
            final_price: String,
        }
        #[derive(Deserialize)]
        struct Currency {
            code: String,
        }
        let url =
            format!("{}/products/{id}/prices?countryCode={}", self.endpoints.api, locale.country);
        let raw: Raw = match self.get(url, "the price").await {
            // GOG answers 400 for products that are not for sale.
            Err(Error::Http { status: 400 | 404, .. }) => return Ok(None),
            other => other?,
        };
        let entry = raw
            .embedded
            .prices
            .iter()
            .find(|p| p.currency.code == locale.currency)
            .or(raw.embedded.prices.first());
        Ok(entry.and_then(|p| {
            // "3899 EUR", in cents.
            let cents = |s: &str| s.split(' ').next()?.parse::<u64>().ok();
            let (base, fin) = (cents(&p.base_price)?, cents(&p.final_price)?);
            let show = |c: u64| format!("{}.{:02} {}", c / 100, c % 100, p.currency.code);
            Some(Price {
                final_price: show(fin),
                base_price: show(base),
                discount: ((base - fin.min(base)) * 100 + base / 2).checked_div(base).unwrap_or(0)
                    as u8,
                free: fin == 0,
            })
        }))
    }

    pub async fn details(&self, id: &str, locale: &Locale) -> Result<GameDetails> {
        let url = format!("{}/v2/games/{id}?locale={}", self.endpoints.api, locale.language);
        let (raw, price) =
            tokio::join!(self.get::<Value>(url, "the game page"), self.price(id, locale));
        Ok(parse_details(id, &raw?, price.ok().flatten()))
    }

    /// Id and playing times of the game with this slug, read from its store
    /// page. No API offers them. `None` if there is no such page any more.
    pub async fn store_page(&self, slug: &str) -> Result<Option<(String, TimeToBeat)>> {
        let url = format!("{}/en/game/{slug}", self.endpoints.www);
        let body = match http::send(self.http.get(url), "the store page").await {
            Err(Error::Http { status: 404, .. }) => return Ok(None),
            other => other?.text().await?,
        };
        Ok(parse_store_page(&body))
    }

    /// Portrait cover from GOG's games database, for library entries.
    pub async fn vertical_cover(&self, id: &str) -> Result<Option<String>> {
        let url = format!("{}/platforms/gog/external_releases/{id}", self.endpoints.gamesdb);
        let raw: Value = match self.get(url, "the cover").await {
            Err(Error::Http { status: 404, .. }) => return Ok(None),
            other => other?,
        };
        Ok(raw["game"]["vertical_cover"]["url_format"]
            .as_str()
            .map(|u| u.replace("{formatter}", "_glx_vertical_cover").replace("{ext}", "jpg")))
    }

    /// Page that starts a purchase. It is only ever shown in the browser.
    pub fn checkout_url(slug: &str) -> Result<String> {
        if slug.is_empty() || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(Error::other("This product has no store page"));
        }
        Ok(format!("https://www.gog.com/en/checkout/manual/{slug}"))
    }

    // ---- social --------------------------------------------------------

    pub async fn friends(&self) -> Result<Vec<Friend>> {
        let user = self.auth.user_id().await.ok_or(Error::NotLoggedIn)?;
        let url = format!("{}/users/{user}/friends", self.endpoints.chat);
        let raw: Value = self.authed("your friends", |c| c.get(&url)).await?;
        let items = raw["items"].as_array().or(raw.as_array()).cloned().unwrap_or_default();
        let mut friends: Vec<Friend> = items
            .iter()
            .filter_map(|f| {
                Some(Friend {
                    id: text(&f["user_id"]).or_else(|| text(&f["id"]))?,
                    name: clean(&text(&f["username"])?),
                })
            })
            .collect();
        friends.sort_by_key(|f| f.name.to_lowercase());
        Ok(friends)
    }

    /// Profile page of a user on gog.com.
    pub fn profile_url(name: &str) -> Result<String> {
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::other("This user has no profile page"));
        }
        Ok(format!("https://www.gog.com/u/{name}"))
    }

    /// Games on the profile of a friend, as far as the user may see them. `None`
    /// if they are hidden.
    pub async fn profile(&self, friend: &Friend) -> Result<Option<Profile>> {
        let page = Self::profile_url(&friend.name)?;
        let page = page.replace("https://www.gog.com", &self.endpoints.embed);
        let url = format!("{page}/games/stats?sort=recent_playtime&order=desc&page=1");
        match self.authed::<Value>("the profile", |c| c.get(&url)).await {
            Err(Error::Http { status: 401 | 403 | 404, .. }) => Ok(None),
            other => Ok(Some(parse_profile(&friend.id, &other?))),
        }
    }

    pub async fn achievements(&self, client_id: &str, secret: &str) -> Result<Vec<Achievement>> {
        #[derive(Deserialize)]
        struct Raw {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            name: String,
            #[serde(default)]
            description: String,
            date_unlocked: Option<String>,
            #[serde(default)]
            rarity: f32,
            #[serde(default)]
            visible: bool,
        }
        let token = self.auth.game_token(client_id, secret).await?;
        let url = format!(
            "{}/clients/{client_id}/users/{}/achievements",
            self.endpoints.gameplay, token.user_id
        );
        let req = self.http.get(url).bearer_auth(&token.access_token).header("X-Gog-Lc", "en-US");
        let raw: Raw = match http::json(req, "achievements").await {
            Err(Error::Http { status: 404, .. }) => return Ok(Vec::new()),
            other => other?,
        };
        Ok(raw
            .items
            .into_iter()
            .map(|i| Achievement {
                name: clean(&i.name),
                description: clean(&i.description),
                unlocked: i.date_unlocked,
                rarity: i.rarity,
                visible: i.visible,
            })
            .collect())
    }

    pub fn request(&self, method: Method, url: &str) -> RequestBuilder {
        self.http.request(method, url)
    }

    pub fn login_url() -> &'static str {
        auth::LOGIN_URL
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// GOG image URLs come without a scheme in some answers.
fn absolute(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("//") { format!("https://{rest}") } else { url.to_owned() }
}

fn parse_details(id: &str, raw: &Value, price: Option<Price>) -> GameDetails {
    let embedded = &raw["_embedded"];
    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().filter_map(|x| x["name"].as_str()).map(clean).collect())
            .unwrap_or_default()
    };
    let store = raw["_links"]["store"]["href"].as_str().unwrap_or("");
    let mut languages: Vec<String> = embedded["localizations"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l["_embedded"]["language"]["name"].as_str())
                .map(clean)
                .collect()
        })
        .unwrap_or_default();
    languages.dedup();
    GameDetails {
        id: id.to_owned(),
        title: clean(embedded["product"]["title"].as_str().unwrap_or("Unknown")),
        slug: store.rsplit('/').next().unwrap_or("").to_owned(),
        description: rich_text(raw["description"].as_str().unwrap_or("")),
        developers: names(&embedded["developers"]).join(", "),
        publisher: clean(embedded["publisher"]["name"].as_str().unwrap_or("")),
        release_date: embedded["product"]["globalReleaseDate"]
            .as_str()
            .and_then(|d| d.get(..10))
            .unwrap_or("")
            .to_owned(),
        genres: names(&embedded["tags"]),
        features: names(&embedded["features"]),
        languages,
        systems: embedded["supportedOperatingSystems"]
            .as_array()
            .map(|a| {
                a.iter().filter_map(|s| s["operatingSystem"]["name"].as_str()).map(clean).collect()
            })
            .unwrap_or_default(),
        // Reported in megabytes.
        size: raw["size"].as_u64().unwrap_or(0) * 1_000_000,
        cover: raw["_links"]["boxArtImage"]["href"].as_str().map(absolute),
        screenshots: embedded["screenshots"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s["_links"]["self"]["href"].as_str())
                    .map(|u| absolute(&u.replace("{formatter}", "ggvgm")))
                    .collect()
            })
            .unwrap_or_default(),
        price,
        rating: None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryPage {
    #[serde(default = "one")]
    total_pages: u32,
    #[serde(default)]
    products: Vec<LibraryProduct>,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryProduct {
    #[serde(deserialize_with = "id_string")]
    id: String,
    title: String,
    #[serde(default)]
    slug: String,
    image: Option<String>,
    #[serde(default)]
    category: String,
    works_on: Option<WorksOn>,
    updates: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(Default)]
struct WorksOn {
    windows: bool,
    linux: bool,
}

impl LibraryProduct {
    fn into_game(self, hidden: bool) -> Game {
        let works = self.works_on.unwrap_or_default();
        Game {
            id: self.id,
            title: clean(&self.title),
            slug: self.slug,
            cover: self.image.map(|i| format!("{}_392.jpg", absolute(&i))),
            genre: clean(&self.category),
            linux: works.linux,
            windows: works.windows,
            updated: self.updates.unwrap_or(0) > 0,
            hidden,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPage {
    pages: u32,
    product_count: u32,
    products: Vec<CatalogProduct>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogProduct {
    #[serde(deserialize_with = "id_string")]
    id: String,
    slug: String,
    title: String,
    cover_vertical: Option<String>,
    price: Option<CatalogPrice>,
    #[serde(default)]
    reviews_rating: f32,
    release_date: Option<String>,
    #[serde(default)]
    developers: Vec<String>,
    #[serde(default)]
    genres: Vec<Named>,
    #[serde(default)]
    operating_systems: Vec<String>,
    #[serde(default)]
    product_state: String,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPrice {
    #[serde(rename = "final")]
    final_price: Option<String>,
    base: Option<String>,
    discount: Option<String>,
    final_money: Option<Money>,
}

#[derive(Deserialize)]
struct Money {
    amount: String,
}

impl CatalogProduct {
    fn into_item(self) -> StoreItem {
        StoreItem {
            id: self.id,
            // Catalogue slugs use `_`, exactly like checkout URLs.
            slug: self.slug,
            title: clean(&self.title),
            cover: self.cover_vertical.map(|u| absolute(&u)),
            price: self.price.and_then(|p| {
                Some(Price {
                    final_price: clean(&p.final_price?),
                    base_price: clean(&p.base.unwrap_or_default()),
                    discount: p
                        .discount
                        .and_then(|d| d.trim_matches(['-', '%']).parse().ok())
                        .unwrap_or(0),
                    free: p
                        .final_money
                        .and_then(|m| m.amount.parse::<f64>().ok())
                        .is_some_and(|a| a == 0.0),
                })
            }),
            // 0 to 50 in the API.
            rating: (self.reviews_rating > 0.0).then_some(self.reviews_rating / 10.0),
            release_date: self.release_date.unwrap_or_default().replace('.', "-"),
            developers: clean(&self.developers.join(", ")),
            genres: self.genres.iter().map(|g| clean(&g.name)).collect(),
            systems: self.operating_systems,
            coming_soon: self.product_state == "coming-soon",
        }
    }
}

#[derive(Deserialize)]
struct Product {
    #[serde(deserialize_with = "id_string")]
    id: String,
    title: String,
    #[serde(default)]
    slug: String,
    images: Option<HashMap<String, Option<String>>>,
    release_date: Option<String>,
    content_system_compatibility: Option<HashMap<String, bool>>,
}

impl Product {
    fn into_item(self, price: Option<Price>) -> StoreItem {
        let systems = self
            .content_system_compatibility
            .map(|m| m.into_iter().filter(|(_, on)| *on).map(|(name, _)| name).collect())
            .unwrap_or_default();
        StoreItem {
            title: clean(&self.title),
            cover: self.images.and_then(|mut i| i.remove("logo2x").flatten()).map(|u| absolute(&u)),
            slug: self.slug,
            price,
            release_date: self
                .release_date
                .and_then(|d| d.get(..10).map(str::to_owned))
                .unwrap_or_default(),
            systems,
            id: self.id,
            ..Default::default()
        }
    }
}

fn parse_profile(user: &str, raw: &Value) -> Profile {
    let items = raw["_embedded"]["items"].as_array().map_or(&[][..], Vec::as_slice);
    let games = items.iter().filter_map(|i| {
        let game = &i["game"];
        // An empty list instead of an object for games never played.
        let stats = &i["stats"][user];
        let path = game["url"].as_str().unwrap_or_default();
        Some(PlayedGame {
            id: text(&game["id"])?,
            title: clean(game["title"].as_str()?),
            url: if path.starts_with("/en/") {
                format!("https://www.gog.com{path}")
            } else {
                String::new()
            },
            seconds: stats["playtime"].as_u64().unwrap_or(0) * 60,
            last_played: stats["lastSession"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map_or(0, |t| t.timestamp()),
            achievements: stats["achievementsPercentage"].as_f64().map(|p| p as f32),
        })
    });
    Profile { games: games.collect(), total: raw["total"].as_u64().unwrap_or(0) }
}

fn parse_store_page(html: &str) -> Option<(String, TimeToBeat)> {
    let after = |text: &'_ str, mark: &str| text.find(mark).map(|i| i + mark.len());
    let id = &html[after(html, "card-product=\"")?..];
    let id = &id[..id.find('"')?];
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut times = TimeToBeat::default();
    let mut rest = html;
    // The page repeats the box, the first four entries are all there is.
    for _ in 0..4 {
        let Some(at) = after(rest, "howlongtobeat-box__time\">") else { break };
        rest = &rest[at..];
        let time = rest.split('<').next().unwrap_or("").trim();
        let hours = time.strip_suffix('h').and_then(|t| t.trim().parse::<f32>().ok());
        let hours = hours.filter(|h| h.is_finite() && *h > 0.0);
        let Some(at) = after(rest, "howlongtobeat-box__name\">") else { break };
        rest = &rest[at..];
        match rest.split('<').next().unwrap_or("").trim() {
            "Main" => times.main = hours,
            "Main + Sides" => times.with_sides = hours,
            "Completionist" => times.complete = hours,
            _ => {}
        }
    }
    Some((id.to_owned(), times))
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_from_the_store_page() {
        let html = r#"<div card-product="42"></div><div class="howlongtobeat-wrapper">
            <span class="howlongtobeat-box__time">30 h</span><span class="howlongtobeat-box__name">Main</span>
            <span class="howlongtobeat-box__time"> 46.5 h </span><span class="howlongtobeat-box__name">Main + Sides</span>
            <span class="howlongtobeat-box__time"> - </span><span class="howlongtobeat-box__name">Completionist</span>"#;
        let (id, t) = super::parse_store_page(html).unwrap();
        assert_eq!(id, "42");
        assert_eq!((t.main, t.with_sides, t.complete), (Some(30.0), Some(46.5), None));
        assert!(super::parse_store_page("<html>the start page</html>").is_none());
    }

    use super::*;

    #[test]
    fn checkout_urls_only_take_slugs() {
        assert_eq!(
            Api::checkout_url("baldurs_gate_iii").unwrap(),
            "https://www.gog.com/en/checkout/manual/baldurs_gate_iii"
        );
        assert!(Api::checkout_url("a/../../evil?x=1").is_err());
        assert!(Api::checkout_url("").is_err());
    }
}
