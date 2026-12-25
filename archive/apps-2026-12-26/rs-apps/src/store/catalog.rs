//! What the Microsoft Store offers, with its prices, discounts and pictures.
//!
//! Lists come from `store.exe`, the command line that belongs to the Microsoft Store and works
//! without its window. The price before a discount and the large pictures are in Microsoft's
//! public catalog. Nothing here signs in or pays.

use std::{
    collections::HashMap,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rs_ui::image::{self, Image};

use crate::{http, json::Json};

/// Prices and lists are asked for again after this time.
const FRESH: Duration = Duration::from_secs(30 * 60);
/// Pictures have a new address when they change.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// More than this makes the address of a question to the catalog too long.
const TOGETHER: usize = 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Product {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub category: String,
    pub logo: String,
    /// As the Store writes it, in the currency of the region.
    pub price: String,
    pub amount: f64,
    /// The price without the discount, written like `price`.
    pub before: Option<String>,
    /// In percent.
    pub discount: u32,
    pub game_pass: bool,
    pub is_game: bool,
    /// Pictures behind a title, and of a box.
    pub wide: Option<String>,
    pub tall: Option<String>,
    pub stars: f32,
    pub ratings: u64,
}

impl Product {
    pub fn is_free(&self) -> bool {
        self.amount <= 0.0
    }
}

#[derive(Debug, Clone, Default)]
pub struct Details {
    pub product: Product,
    pub description: String,
    pub screenshots: Vec<String>,
    pub age: String,
}

/// A list of products.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Query {
    Browse { games: bool, listing: &'static str, sale: bool, game_pass: bool, category: String },
    Search(String),
    Similar(String),
}

impl Query {
    pub fn list(games: bool, listing: &'static str) -> Self {
        Self::Browse { games, listing, sale: false, game_pass: false, category: String::new() }
    }

    pub fn sale(games: bool) -> Self {
        Self::Browse {
            games,
            listing: "top-paid",
            sale: true,
            game_pass: false,
            category: String::new(),
        }
    }

    /// Only ranked lists have more than one page.
    pub fn has_pages(&self) -> bool {
        matches!(self, Self::Browse { .. })
    }

    fn arguments(&self, page: usize) -> Vec<String> {
        let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        match self {
            Self::Browse { games, listing, sale, game_pass, category } => {
                let mut all =
                    words(&[if *games { "browse-games" } else { "browse-apps" }, listing]);
                if *sale {
                    all.extend(words(&["--only-sale", "true"]));
                }
                if *game_pass {
                    all.extend(words(&["--only-game-pass", "true"]));
                }
                if !category.is_empty() {
                    all.extend(words(&["--category", category]));
                }
                if page > 1 {
                    all.extend(words(&["--page", &page.to_string()]));
                }
                all
            }
            // What starts with a dash would be an option.
            Self::Search(text) => words(&["search", text.trim_start_matches(['-', '/', ' '])]),
            Self::Similar(id) => words(&["similar", id]),
        }
    }
}

fn program() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let program = PathBuf::from(local).join(r"Microsoft\WindowsApps\store.exe");
    // An alias has no content of its own, so only its presence can be tested.
    program.symlink_metadata().is_ok().then_some(program)
}

/// Whether the Microsoft Store is installed.
pub fn is_there() -> bool {
    program().is_some()
}

/// Two letters, like `IQ` or `US`. Prices depend on it.
fn region() -> String {
    use windows::Win32::Globalization::GetUserDefaultGeoName;
    let mut buffer = [0u16; 16];
    // SAFETY: the buffer is writable, and its length comes with it.
    let length = unsafe { GetUserDefaultGeoName(&mut buffer) };
    let name = String::from_utf16_lossy(&buffer[..(length.max(1) as usize - 1).min(15)]);
    // Regions such as "001" are not a market.
    let is_market = name.len() == 2 && name.bytes().all(|byte| byte.is_ascii_uppercase());
    if is_market { name } else { "US".into() }
}

fn cache(key: &str) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let folder = rs_ipc::paths::data_dir().ok()?.join("cache").join("store");
    std::fs::create_dir_all(&folder).ok()?;
    // FNV-1a. Only has to be the same in every version of this program.
    let number = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    Some(folder.join(format!("{number:016x}")))
}

fn age(file: &std::path::Path) -> Option<Duration> {
    file.metadata().ok()?.modified().ok()?.elapsed().ok()
}

/// From the disk if it is not too old, otherwise from `ask`.
fn cached(key: &str, most: Duration, ask: impl FnOnce() -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let file = cache(key);
    if let Some(file) = &file
        && age(file).is_some_and(|age| age < most)
        && let Ok(known) = std::fs::read(file)
    {
        return Ok(known);
    }
    let answer = ask()?;
    if let Some(file) = file {
        // Renamed into place, so that nobody reads half a file.
        let new = file.with_extension(format!("{:?}", std::thread::current().id()));
        if std::fs::write(&new, &answer).and_then(|()| std::fs::rename(&new, &file)).is_err() {
            let _ = std::fs::remove_file(new);
        }
    }
    Ok(answer)
}

/// Removes what was not needed for a long time.
pub fn clean() {
    let Some(folder) = cache("").and_then(|file| file.parent().map(PathBuf::from)) else { return };
    for item in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if age(&item.path()).is_some_and(|age| age > KEPT) {
            let _ = std::fs::remove_file(item.path());
        }
    }
}

/// The `data` of every line that is an answer.
fn ask(arguments: &[String], most: Duration) -> Result<Vec<Json>> {
    let market = region();
    let key = format!("{market} {}", arguments.join("\n"));
    let answer = cached(&key, most, || {
        const NO_WINDOW: u32 = 0x0800_0000;
        let program = program().context("the Microsoft Store is not installed")?;
        let output = Command::new(program)
            .args(arguments)
            .args(["--market", &market, "--language", "en-US", "--format", "jsonl"])
            .stdin(Stdio::null())
            .creation_flags(NO_WINDOW)
            .output()
            .context("could not ask the Microsoft Store")?;
        read(&String::from_utf8_lossy(&output.stdout))?;
        Ok(output.stdout)
    })?;
    read(&String::from_utf8_lossy(&answer))
}

fn read(text: &str) -> Result<Vec<Json>> {
    let mut found = Vec::new();
    let mut complete = false;
    for line in text.lines().filter(|line| line.starts_with('{')) {
        let line = Json::parse(line).context("the answer of the Microsoft Store is damaged")?;
        match line.get("type").text() {
            "item" | "result" => found.push(line.get("data").clone()),
            "completed" => complete = line.get("data").get("status").text() == "succeeded",
            "error" => bail!("{}", line.get("data").get("message").text()),
            _ => {}
        }
    }
    if !complete {
        bail!("the Microsoft Store did not answer");
    }
    Ok(found)
}

fn product(data: &Json) -> Option<Product> {
    let text = |name: &str| data.get(name).text().trim().to_owned();
    let (id, name) = (text("productId"), text("name"));
    // Goes into addresses and command lines.
    let is_id = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric());
    (is_id && !name.is_empty()).then(|| Product {
        name,
        publisher: text("publisherName"),
        category: data.get("categories").list().first().map_or("", Json::text).to_owned(),
        logo: address(data.get("logo").text()).unwrap_or_default(),
        price: text("displayPrice"),
        amount: data.get("price").number().unwrap_or(0.0),
        game_pass: *data.get("includedWithGamepass") == Json::Bool(true),
        is_game: data.get("productFamilyName").text() == "Games",
        id,
        ..Product::default()
    })
}

fn address(text: &str) -> Option<String> {
    let text = text.trim();
    let whole = if text.starts_with("//") { format!("https:{text}") } else { text.to_owned() };
    whole.starts_with("https://").then_some(whole)
}

pub fn fetch(query: &Query, page: usize) -> Result<Vec<Product>> {
    let found = ask(&query.arguments(page), FRESH)?;
    let mut products: Vec<Product> = Vec::new();
    for product in found.iter().filter_map(product) {
        // Some are in a list twice.
        if !products.iter().any(|known| known.id == product.id) {
            products.push(product);
        }
    }
    Ok(products)
}

pub fn details(id: &str) -> Result<Details> {
    let found = ask(&["show".into(), id.to_owned()], FRESH)?;
    let data = found.first().context("the Microsoft Store does not know this product")?;
    let more = data.get("productDetails");
    let rating = data.get("ratingSummary");
    let mut product = product(more).context("the answer has no product")?;
    product.stars = rating.get("averageRating").number().unwrap_or(0.0) as f32;
    product.ratings = (1..=5)
        .filter_map(|stars| rating.get(&format!("star{stars}Count")).number())
        .map(|count| count.max(0.0) as u64)
        .sum();
    let mut all = [product];
    if let Err(error) = complete(&mut all) {
        tracing::warn!("no more about {id}: {error:#}");
    }
    let [product] = all;
    Ok(Details {
        product,
        description: more.get("description").text().trim().to_owned(),
        screenshots: more
            .get("screenshots")
            .list()
            .iter()
            .filter_map(|item| address(item.text()))
            .take(12)
            .collect(),
        age: more.get("productRatingLongName").text().trim().to_owned(),
    })
}

pub fn categories(games: bool) -> Result<Vec<String>> {
    let command = if games { "game-categories" } else { "app-categories" };
    let found = ask(&[command.into()], KEPT)?;
    let names = found.iter().map(|item| item.get("id").text().to_owned());
    Ok(names.filter(|name| !name.is_empty()).collect())
}

/// Adds prices without a discount, ratings and large pictures from the public catalog.
pub fn complete(products: &mut [Product]) -> Result<()> {
    let market = region();
    // Programs with an installer of their own have such a number, and are not in the catalog.
    let ids: Vec<String> = products
        .iter()
        .filter(|product| !product.id.starts_with("XP"))
        .map(|product| product.id.clone())
        .collect();
    let mut known: HashMap<String, Json> = HashMap::new();
    for ids in ids.chunks(TOGETHER) {
        let url = format!(
            "https://displaycatalog.mp.microsoft.com/v7.0/products?bigIds={}&market={market}\
             &languages=en-US&fieldsTemplate=Browse",
            ids.join(",")
        );
        let answer = cached(&url, FRESH, || http::get(&url))?;
        let answer = Json::parse(&String::from_utf8_lossy(&answer))
            .context("the answer of the catalog is damaged")?;
        for item in answer.get("Products").list() {
            known.insert(item.get("ProductId").text().to_uppercase(), item.clone());
        }
    }
    for product in products {
        if let Some(item) = known.get(&product.id.to_uppercase()) {
            add(product, item);
        }
    }
    Ok(())
}

fn add(product: &mut Product, item: &Json) {
    let images =
        item.get("LocalizedProperties").list().first().map_or(&[][..], |p| p.get("Images").list());
    let picture = |purposes: &[&str]| {
        purposes.iter().find_map(|purpose| {
            let of_kind =
                images.iter().filter(|image| image.get("ImagePurpose").text() == *purpose);
            let size = |image: &&Json| image.get("Width").number().unwrap_or(0.0) as u32;
            address(of_kind.max_by_key(size)?.get("Uri").text())
        })
    };
    product.wide = picture(&["SuperHeroArt", "Hero", "TitledHeroArt"]);
    product.tall = picture(&["Poster"]);
    if product.logo.is_empty() {
        product.logo = picture(&["BoxArt", "Logo", "Tile"]).unwrap_or_default();
    }
    let usage = item.get("MarketProperties").list().first().map(|market| market.get("UsageData"));
    let all = usage.and_then(|usage| {
        usage.list().iter().find(|data| data.get("AggregateTimeSpan").text() == "AllTime")
    });
    if let Some(all) = all
        && product.ratings == 0
    {
        product.stars = all.get("AverageRating").number().unwrap_or(0.0) as f32;
        product.ratings = all.get("RatingCount").number().unwrap_or(0.0).max(0.0) as u64;
    }
    // There are other offers as well, such as trials and those for members. The one that counts
    // is the one with the price of the list.
    let offers = item.get("DisplaySkuAvailabilities").list().iter();
    let usual = offers
        .flat_map(|sku| sku.get("Availabilities").list())
        .map(|offer| offer.get("OrderManagementData").get("Price"))
        .filter_map(|price| Some((price.get("ListPrice").number()?, price.get("MSRP").number()?)))
        .find(|(now, usual)| (now - product.amount).abs() < 0.005 && *usual > now + 0.005);
    if let Some((now, usual)) = usual {
        product.before = with_amount(&product.price, usual);
        product.discount = ((1.0 - now / usual) * 100.0).round() as u32;
    }
}

/// `$22.49` with another number in it: `$29.99`. Keeps the currency and how it is written.
fn with_amount(like: &str, amount: f64) -> Option<String> {
    let start = like.find(|c: char| c.is_ascii_digit())?;
    let end = like.rfind(|c: char| c.is_ascii_digit())? + 1;
    let number = &like[start..end];
    let sign = number.char_indices().rev().find(|(_, c)| !c.is_ascii_digit());
    let (digits, point) = match sign {
        Some((at, c)) if number.len() - at == 3 && (c == '.' || c == ',') => (2, c),
        // A price like `Free` has no digits, and one in yen no decimals.
        _ => (0, '.'),
    };
    let number = format!("{amount:.digits$}").replace('.', &point.to_string());
    Some(format!("{}{number}{}", &like[..start], &like[end..]))
}

/// The picture of a program that comes from elsewhere, if the Store has the same one.
pub fn logo_of(name: &str) -> Option<String> {
    let found = ask(&Query::Search(name.to_owned()).arguments(1), KEPT).ok()?;
    let wanted = plain(name);
    let mut all = found.iter().filter_map(product);
    all.find(|product| !product.logo.is_empty() && is_same(&plain(&product.name), &wanted))
        .map(|product| product.logo)
}

/// Only letters and digits, in words.
pub fn plain(name: &str) -> String {
    let words = name.to_lowercase();
    let words: Vec<&str> =
        words.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// `spotify music and podcasts` is `spotify`, but `spotifyer` is not.
fn is_same(long: &str, short: &str) -> bool {
    !short.is_empty()
        && long.strip_prefix(short).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// How a picture is fitted into its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fit {
    /// All of it is there.
    Whole,
    /// No part of the place is empty.
    Cover,
}

/// Of exactly this size in pixels, with round corners.
pub fn picture(url: &str, size: (u32, u32), radius: f32, fit: Fit) -> Result<Image> {
    let (width, height) = size;
    let more = if url.contains('?') { '&' } else { '?' };
    // Art is ten times smaller as JPEG. Logos may be transparent.
    let kind = if fit == Fit::Cover { "&q=85&format=jpg" } else { "" };
    let sized = format!("{url}{more}w={width}&h={height}{kind}");
    let bytes = cached(&sized, KEPT, || http::get(&sized).or_else(|_| http::get(url)))?;
    let image = image::decode(&bytes).context("not a picture")?;
    let mut image = fitted(&image, width as usize, height as usize, fit);
    round(&mut image, radius);
    Ok(image)
}

fn fitted(image: &Image, width: usize, height: usize, fit: Fit) -> Image {
    let (w, h) = (image.width.max(1) as f32, image.height.max(1) as f32);
    let (across, down) = (width as f32 / w, height as f32 / h);
    let factor = if fit == Fit::Cover { across.max(down) } else { across.min(down) };
    let size = |side: f32| (side * factor).round().max(1.0) as usize;
    let image = image.resize(size(w), size(h));
    if fit == Fit::Whole {
        return image;
    }
    let (left, top) =
        (image.width.saturating_sub(width) / 2, image.height.saturating_sub(height) / 2);
    let pixel = |x: usize, y: usize| {
        let (x, y) = ((x + left).min(image.width - 1), (y + top).min(image.height - 1));
        image.pixels[y * image.width + x]
    };
    let pixels = (0..width * height).map(|at| pixel(at % width, at / width)).collect();
    Image::new(width, height, pixels)
}

/// Makes the corners transparent.
fn round(image: &mut Image, radius: f32) {
    let (width, height) = (image.width, image.height);
    let radius = radius.min(width as f32 / 2.0).min(height as f32 / 2.0);
    if radius <= 0.0 {
        return;
    }
    let edge = radius.ceil() as usize;
    for y in (0..edge).chain(height - edge..height) {
        for x in (0..edge).chain(width - edge..width) {
            let from = |at: usize, all: usize| {
                let at = at as f32 + 0.5;
                (radius - at).max(at - (all as f32 - radius)).max(0.0)
            };
            let inside = radius + 0.5 - from(x, width).hypot(from(y, height));
            if inside < 1.0 {
                let share = (inside.max(0.0) * 255.0) as u32;
                let pixel = &mut image.pixels[y * width + x];
                // Premultiplied, so every part gets smaller.
                let part = |shift: u32| ((*pixel >> shift & 0xff) * share / 255) << shift;
                *pixel = part(24) | part(16) | part(8) | part(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = concat!(
        r#"{"schemaVersion":1,"command":"browse-games","type":"metadata","data":{"title":"T"}}"#,
        "\n",
        r#"{"type":"item","data":{"productId":"9NXP44L49SHJ","name":"Mine\u0026craft","#,
        r#""publisherName":"Microsoft Studios","categories":["Action \u0026 adventure"],"logo":"","#,
        r#""displayPrice":"$22.49","price":22.49,"includedWithGamepass":true,"#,
        r#""productFamilyName":"Games"}}"#,
        "\n",
        r#"{"type":"completed","data":{"status":"succeeded","count":1,"partial":false}}"#,
    );

    #[test]
    fn lists_and_discounts() {
        let found = read(LIST).unwrap();
        let mut game = product(&found[0]).unwrap();
        assert_eq!((game.name.as_str(), game.price.as_str()), ("Mine&craft", "$22.49"));
        assert!(game.game_pass && game.is_game && !game.is_free());
        let item = Json::parse(
            r#"{"LocalizedProperties": [{"Images": [
                {"ImagePurpose": "Logo", "Width": 50, "Uri": "//a.b/small"},
                {"ImagePurpose": "Logo", "Width": 300, "Uri": "//a.b/large"},
                {"ImagePurpose": "Poster", "Width": 720, "Uri": "http://a.b/unsafe"}]}],
              "MarketProperties": [{"UsageData": [
                {"AggregateTimeSpan": "AllTime", "AverageRating": 4.6, "RatingCount": 63154}]}],
              "DisplaySkuAvailabilities": [{"Availabilities": [
                {"OrderManagementData": {"Price": {"ListPrice": 0.0, "MSRP": 29.99}}},
                {"OrderManagementData": {"Price": {"ListPrice": 22.49, "MSRP": 29.99}}}]}]}"#,
        )
        .unwrap();
        add(&mut game, &item);
        assert_eq!((game.before.as_deref(), game.discount), (Some("$29.99"), 25));
        assert_eq!(
            (game.logo.as_str(), game.tall, game.ratings),
            ("https://a.b/large", None, 63154)
        );
        // Cut off in the middle, or refused.
        assert!(read(LIST.rsplit_once('\n').unwrap().0).is_err());
        assert!(read(r#"{"type":"error","data":{"message":"no"}}"#).is_err() && read("").is_err());
    }

    #[test]
    fn prices_keep_their_look() {
        let same = |like: &str, amount: f64| with_amount(like, amount).unwrap();
        assert_eq!(same("$22.49", 1029.99), "$1029.99");
        assert_eq!(same("22,49 €", 29.99), "29,99 €");
        assert_eq!(same("¥2,350", 3000.0), "¥3000");
        assert_eq!(same("USD$ 5.00+", 7.5), "USD$ 7.50+");
        assert_eq!(with_amount("Free", 1.0), None);
    }

    #[test]
    fn questions() {
        let words = Query::sale(true).arguments(2).join(" ");
        assert_eq!(words, "browse-games top-paid --only-sale true --page 2");
        assert_eq!(Query::Search("--market x".into()).arguments(1)[1], "market x");
        assert!(is_same(&plain("Spotify - Music"), "spotify") && !is_same("spotifyer", "spotify"));
        assert_eq!(region().len(), 2);
    }

    #[test]
    fn pictures_fill_their_place() {
        let image = Image::new(4, 2, vec![0xffff_ffff; 8]);
        let whole = fitted(&image, 40, 40, Fit::Whole);
        assert_eq!((whole.width, whole.height), (40, 20));
        let mut cover = fitted(&image, 40, 40, Fit::Cover);
        assert_eq!((cover.width, cover.height), (40, 40));
        round(&mut cover, 10.0);
        assert_eq!((cover.pixels[0], cover.pixels[20 * 40 + 20]), (0, 0xffff_ffff));
        round(&mut Image::new(1, 1, vec![0]), 9.0);
    }

    #[test]
    #[ignore = "asks the Microsoft Store"]
    fn internet_store() {
        let mut games = fetch(&Query::sale(true), 1).unwrap();
        complete(&mut games).unwrap();
        let cheaper = games.iter().filter(|game| game.before.is_some()).count();
        println!("{} on sale, {cheaper} with the usual price: {:?}", games.len(), games[0]);
        assert!(games.len() > 5 && cheaper * 2 > games.len());
        let more = details(&games[0].id).unwrap();
        assert!(!more.description.is_empty() && !more.screenshots.is_empty());
        let url = games[0].wide.as_ref().unwrap();
        let image = picture(url, (320, 180), 8.0, Fit::Cover).unwrap();
        assert_eq!((image.width, image.height), (320, 180));
        println!("{:?}", logo_of("VLC"));
    }
}
