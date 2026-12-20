//! The look that whoever runs the app chooses: colors for light and dark, and a
//! logo. It is in the data folder, and can change while the server runs.
//! Browsers get it as a style sheet, with a script for the choice of each person.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use app_data::{Folder, StoredTheme};
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Response, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::http::{not_found, wrong_method};
use crate::log::{log, log_error, log_warn};

const CSS: &str = "/_app/theme.css";
pub(crate) const SCRIPT: &str = "/_app/theme.js";
const LOGO: &str = "/_app/logo";
const CODE: &str = include_str!("theme.js");
/// Bytes of the logo.
const LOGO_MOST: usize = 200 * 1024;
/// How often to look for changes by other processes.
const PAUSE: Duration = Duration::from_millis(500);

/// Each of them as `#rrggbb`, or the default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Colors {
    #[serde(skip_serializing_if = "Option::is_none")]
    accent: Option<String>,
    /// Of text on the accent.
    #[serde(skip_serializing_if = "Option::is_none")]
    on_accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<String>,
    /// Of cards and tables, as is `card_text`.
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header: Option<String>,
    /// Of the first, third and so on row of a table.
    #[serde(skip_serializing_if = "Option::is_none")]
    row_odd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_even: Option<String>,
}

/// These, unless chosen, are another color: its name in CSS, and of which.
/// Each comes after the one that it follows.
const FOLLOWS: [(&str, &str); 5] = [
    ("card", "background"),
    ("card-text", "text"),
    ("header", "background"),
    ("row-odd", "card"),
    ("row-even", "card"),
];

/// How large things are, in percent. Text sets the size of the page's text,
/// which `rem` and `em` follow. The others are on top of that.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sizes {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    padding: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    margin: Option<u16>,
}

/// The least and most of each size, in percent.
const TEXT: (u16, u16) = (75, 150);
const SPACE: (u16, u16) = (50, 200);

impl Sizes {
    fn check(&self) -> Result<()> {
        let all = [
            ("text", self.text, TEXT),
            ("padding", self.padding, SPACE),
            ("margin", self.margin, SPACE),
        ];
        for (name, size, (least, most)) in all {
            if size.is_some_and(|size| !(least..=most).contains(&size)) {
                return Err(format!("the {name} size must be {least} to {most} percent"));
            }
        }
        Ok(())
    }

    /// Declarations for `:root`. Padding and margin are numbers for `calc`.
    fn variables(&self) -> String {
        let factor = |size: Option<u16>| f32::from(size.unwrap_or(100)) / 100.0;
        format!(
            "  --theme-padding: {};\n  --theme-margin: {};\n",
            factor(self.padding),
            factor(self.margin)
        )
    }

    /// The size of the page's text, if chosen. It has no weight, so that any
    /// rule of the app's wins.
    fn root(&self) -> String {
        match self.text {
            Some(text) if text != 100 => format!(":where(:root) {{ font-size: {text}%; }}\n"),
            _ => String::new(),
        }
    }
}

impl Colors {
    /// Each with its name in CSS, and its defaults for light and dark.
    fn all(&self) -> [(&'static str, &Option<String>, &'static str, &'static str); 11] {
        [
            ("accent", &self.accent, "#2950c7", "#8fa8ff"),
            ("on-accent", &self.on_accent, "#ffffff", "#16161a"),
            ("background", &self.background, "#ffffff", "#16161a"),
            ("text", &self.text, "#1b1b1f", "#ececf1"),
            ("panel", &self.panel, "#f3f3f6", "#222228"),
            ("line", &self.line, "#d4d4dc", "#3a3a44"),
            // The defaults of these are of the colors that they follow.
            ("card", &self.card, "#ffffff", "#16161a"),
            ("card-text", &self.card_text, "#1b1b1f", "#ececf1"),
            ("header", &self.header, "#ffffff", "#16161a"),
            ("row-odd", &self.row_odd, "#ffffff", "#16161a"),
            ("row-even", &self.row_even, "#ffffff", "#16161a"),
        ]
    }

    /// The colors that the server's own pages use, with their defaults there,
    /// which are not those of `all`.
    fn on_pages(&self) -> [(&'static str, &Option<String>, &'static str); 4] {
        [
            ("accent", &self.accent, "#1d5fd1"),
            ("on-accent", &self.on_accent, "#fff"),
            ("background", &self.background, "Canvas"),
            ("text", &self.text, "CanvasText"),
        ]
    }

    /// The values are written into CSS, so nothing else may get in.
    fn check(&self, mode: &str) -> Result<()> {
        for (name, value, ..) in self.all() {
            let is_color = |value: &String| {
                let digits = value.strip_prefix('#');
                digits.is_some_and(|digits| {
                    digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            };
            if value.as_ref().is_some_and(|value| !is_color(value)) {
                return Err(format!("{mode} {name} must be a color such as \"#2950c7\""));
            }
        }
        Ok(())
    }
}

/// A name in CSS, as it is in JSON.
fn camel(name: &str) -> String {
    let mut parts = name.split('-');
    let mut camel = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let mut letters = part.chars();
        camel.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        camel.push_str(letters.as_str());
    }
    camel
}

/// The kind of an image, from how it starts. SVG is not among them, since it can
/// hold scripts.
fn kind(image: &[u8]) -> Option<&'static str> {
    if image.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if image.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if image.starts_with(b"RIFF") && image.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// Whether the CSS gives the variable a value. Using it is something else.
fn sets(style: &str, name: &str) -> bool {
    let variable = format!("--{name}");
    let mut after = style.split(&variable).skip(1);
    after.any(|rest| rest.trim_start().starts_with(':'))
}

/// As it is exported and imported.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    light: Colors,
    dark: Colors,
    #[serde(skip_serializing_if = "is_default_sizes")]
    sizes: Sizes,
    /// In base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    logo: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Both {
    light: Colors,
    dark: Colors,
    #[serde(skip_serializing_if = "is_default_sizes")]
    sizes: Sizes,
}

fn is_default_sizes(sizes: &Sizes) -> bool {
    *sizes == Sizes::default()
}

impl Theme {
    /// Reads and checks what [`Self::json`] gives.
    pub fn parse(json: &[u8]) -> Result<Self> {
        let theme: Self = serde_json::from_slice(json)
            .map_err(|error| format!("this is not a theme: {error}"))?;
        theme.stored()?;
        Ok(theme)
    }

    pub fn json(&self) -> String {
        serde_json::to_string_pretty(self).expect("is plain data")
    }

    fn stored(&self) -> Result<StoredTheme> {
        self.light.check("light")?;
        self.dark.check("dark")?;
        self.sizes.check()?;
        let logo = self.logo.as_ref().map(|logo| {
            let image = BASE64
                .decode(logo)
                .map_err(|_| "the logo must be in base64".to_string())?;
            if image.len() > LOGO_MOST {
                return Err(format!("the logo can have at most {} kB", LOGO_MOST / 1024));
            }
            match kind(&image) {
                Some(_) => Ok(image),
                None => Err("the logo must be a PNG, JPEG or WebP image".into()),
            }
        });
        let colors = Both {
            light: self.light.clone(),
            dark: self.dark.clone(),
            sizes: self.sizes.clone(),
        };
        let is_default = colors.light == Colors::default()
            && colors.dark == Colors::default()
            && is_default_sizes(&colors.sizes);
        Ok(StoredTheme {
            colors: (!is_default).then(|| serde_json::to_vec(&colors).expect("is plain data")),
            logo: logo.transpose()?,
        })
    }

    /// What is stored, without what is not right, and why it is not.
    fn read(stored: &StoredTheme) -> (Self, Vec<String>) {
        let mut theme = Self::default();
        let mut problems = Vec::new();
        if let Some(colors) = &stored.colors {
            let colors = serde_json::from_slice::<Both>(colors)
                .map_err(|error| error.to_string())
                .and_then(|colors| {
                    colors.light.check("light")?;
                    colors.dark.check("dark")?;
                    colors.sizes.check()?;
                    Ok(colors)
                });
            match colors {
                Ok(colors) => {
                    (theme.light, theme.dark) = (colors.light, colors.dark);
                    theme.sizes = colors.sizes;
                }
                Err(problem) => problems.push(format!("the stored colors are not used: {problem}")),
            }
        }
        if let Some(logo) = &stored.logo {
            match kind(logo) {
                Some(_) => theme.logo = Some(BASE64.encode(logo)),
                None => problems.push("the stored logo is not an image, so it is not used".into()),
            }
        }
        (theme, problems)
    }

    pub fn has_logo(data: &Folder) -> bool {
        data.theme().is_ok_and(|theme| theme.logo.is_some())
    }

    /// The colors where none are chosen, for the dashboard to show.
    pub fn defaults() -> serde_json::Value {
        let none = Colors::default();
        let mode = |pick: fn(&'static str, &'static str) -> &'static str| {
            let colors = none
                .all()
                .into_iter()
                .map(|(name, _, light, dark)| (camel(name), pick(light, dark).into()));
            serde_json::Value::Object(colors.collect())
        };
        let follows = FOLLOWS.map(|(name, other)| (camel(name), camel(other).into()));
        serde_json::json!({
            "light": mode(|light, _| light),
            "dark": mode(|_, dark| dark),
            "follows": serde_json::Value::Object(follows.into_iter().collect()),
        })
    }

    /// Of the data folder.
    pub fn load(data: &Folder) -> Result<Self> {
        Ok(Self::read(&data.theme()?).0)
    }

    /// Replaces all of the data folder's theme. The default one removes it.
    pub fn save(&self, data: &Folder) -> Result<()> {
        data.set_theme(&self.stored()?)
    }

    /// For the server's own pages: only what was chosen, so that they look as
    /// they did without a theme. `style` is the app's, which comes later.
    fn page_css(&self, style: &str) -> String {
        let mut css = String::new();
        let all: Vec<_> = (self.light.on_pages().into_iter())
            .zip(self.dark.on_pages())
            .collect();
        // Text must be readable on what it is on, so if the app sets one color
        // of such a pair, the theme gives neither.
        for pair in all.chunks(2) {
            if pair.iter().any(|((name, ..), _)| sets(style, name)) {
                continue;
            }
            for ((name, chosen, default), (_, chosen_dark, _)) in pair {
                if chosen.is_none() && chosen_dark.is_none() {
                    continue;
                }
                let light = chosen.as_deref().unwrap_or(default);
                let dark = chosen_dark.as_deref().unwrap_or(default);
                css += &format!("  --theme-{name}: light-dark({light}, {dark});\n");
            }
        }
        if self.sizes != Sizes::default() {
            css += &self.sizes.variables();
        }
        match css.is_empty() {
            true => css,
            false => format!(":root {{\n{css}}}\n{}", self.sizes.root()),
        }
    }

    fn css(&self) -> String {
        let mut css = String::from(":root {\n  color-scheme: light dark;\n");
        let mut colors: Vec<(&str, String, String)> = Vec::new();
        for (light, dark) in self.light.all().into_iter().zip(self.dark.all()) {
            let (name, chosen, default, _) = light;
            let (_, chosen_dark, _, default_dark) = dark;
            let followed = FOLLOWS.iter().find(|(follows, _)| *follows == name);
            let followed = followed.and_then(|(_, other)| {
                let other = colors.iter().find(|(name, ..)| name == other)?;
                Some((other.1.clone(), other.2.clone()))
            });
            let (default, default_dark) =
                followed.unwrap_or_else(|| (default.into(), default_dark.into()));
            let light = chosen.clone().unwrap_or(default);
            let dark = chosen_dark.clone().unwrap_or(default_dark);
            css += &format!("  --theme-{name}: light-dark({light}, {dark});\n");
            colors.push((name, light, dark));
        }
        css += &self.sizes.variables();
        css + "}\n:root[data-theme=\"light\"] { color-scheme: light; }\n:root[data-theme=\"dark\"] { color-scheme: dark; }\n"
            + &self.sizes.root()
    }
}

/// One file as browsers get it.
struct File {
    bytes: Bytes,
    kind: &'static str,
    tag: String,
}

impl File {
    fn new(bytes: Vec<u8>, kind: &'static str) -> Self {
        let tag = format!("\"{}\"", &app_bundle::hash(&bytes)[..32]);
        Self {
            bytes: bytes.into(),
            kind,
            tag,
        }
    }

    fn respond(&self, method: &Method, headers: &HeaderMap) -> Response<Body> {
        if !matches!(*method, Method::GET | Method::HEAD) {
            return wrong_method("GET, HEAD");
        }
        let known = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|tags| tags.to_str().ok());
        let is_known = known.is_some_and(|tags| {
            tags.split(',')
                .any(|tag| tag.trim().trim_start_matches("W/") == self.tag)
        });
        let mut response = match is_known {
            true => {
                let mut response = Response::new(Body::empty());
                *response.status_mut() = StatusCode::NOT_MODIFIED;
                response
            }
            false => Response::new(Body::from(self.bytes.clone())),
        };
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(self.kind));
        let tag = HeaderValue::from_str(&self.tag).expect("is hex");
        headers.insert(header::ETAG, tag);
        // Browsers may keep it, but must ask whether it changed.
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
    }
}

struct Files {
    css: File,
    script: File,
    logo: Option<File>,
    page: Page,
}

/// What the server's own pages take from the theme.
#[derive(Clone)]
pub struct Page {
    /// Rules for a style element.
    pub css: String,
    /// HTML that shows the logo, or nothing.
    pub logo: &'static str,
}

impl Files {
    fn of(stored: &StoredTheme, style: &str) -> Self {
        let (theme, problems) = Theme::read(stored);
        for problem in problems {
            log_warn!("{problem}");
        }
        let logo = stored
            .logo
            .as_ref()
            .and_then(|logo| Some(File::new(logo.clone(), kind(logo)?)));
        let page = Page {
            css: theme.page_css(style),
            logo: match logo {
                // The name of the app follows, so it says nothing more.
                Some(_) => "<img class=\"logo\" src=\"/_app/logo\" alt=\"\">\n",
                None => "",
            },
        };
        Self {
            page,
            css: File::new(theme.css().into_bytes(), "text/css; charset=utf-8"),
            script: File::new(CODE.into(), "text/javascript; charset=utf-8"),
            logo,
        }
    }
}

/// For the dashboard, which has a listener of its own: the same three paths, as
/// stored at this moment. `None` if `path` is not one of them.
pub fn respond_now(
    data: Option<&Folder>,
    path: &str,
    method: &Method,
    headers: &HeaderMap,
) -> Option<Response<Body>> {
    if ![CSS, SCRIPT, LOGO].contains(&path) {
        return None;
    }
    let stored = data.map(Folder::theme).transpose();
    let stored = stored.unwrap_or_else(|problem| {
        log_error!("the theme cannot be read: {problem}");
        None
    });
    Served(RwLock::new(Files::of(&stored.unwrap_or_default(), ""))).respond(path, method, headers)
}

/// The theme of a running app.
pub struct Served(RwLock<Files>);

impl Served {
    /// Follows changes in `data` for as long as this exists. Without it, there
    /// are only the defaults. `style` is the app's for the server's pages.
    pub fn start(data: Option<&Folder>, style: &str) -> Result<Arc<Self>> {
        let style = style.to_string();
        let mut changes = data.map(Folder::theme_changes);
        let stored = match &mut changes {
            Some(changes) => changes.look()?.unwrap_or_default(),
            None => StoredTheme::default(),
        };
        let served = Arc::new(Self(RwLock::new(Files::of(&stored, &style))));
        let Some(mut changes) = changes else {
            return Ok(served);
        };
        let weak = Arc::downgrade(&served);
        let follow = move || {
            let mut last_problem = None;
            loop {
                std::thread::sleep(PAUSE);
                let Some(served) = weak.upgrade() else {
                    return;
                };
                let problem = match changes.look() {
                    Ok(Some(stored)) => {
                        *served.0.write().unwrap() = Files::of(&stored, &style);
                        log!("the theme was changed");
                        None
                    }
                    Ok(None) => None,
                    Err(problem) => Some(problem),
                };
                if problem != last_problem {
                    if let Some(problem) = &problem {
                        log_error!(
                            "the theme stays as it is, because it cannot be read: {problem}"
                        );
                    }
                    last_problem = problem;
                }
            }
        };
        let thread = std::thread::Builder::new().name("theme".into());
        let thread = thread.spawn(follow);
        thread.map_err(|error| format!("cannot follow changes of the theme: {error}"))?;
        Ok(served)
    }

    pub fn page(&self) -> Page {
        self.0.read().unwrap().page.clone()
    }

    /// `None` if `path` is not one of the theme's.
    pub fn respond(
        &self,
        path: &str,
        method: &Method,
        headers: &HeaderMap,
    ) -> Option<Response<Body>> {
        if ![CSS, SCRIPT, LOGO].contains(&path) {
            return None;
        }
        let files = self.0.read().unwrap();
        let file = match path {
            CSS => Some(&files.css),
            SCRIPT => Some(&files.script),
            _ => files.logo.as_ref(),
        };
        Some(match file {
            Some(file) => file.respond(method, headers),
            None => not_found(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[test]
    fn only_colors_and_images_get_in() {
        for color in ["red", "#fff", "#12345g", "#123456;}", "#1234567"] {
            let json = format!(r#"{{"dark":{{"text":{color:?}}}}}"#);
            let problem = Theme::parse(json.as_bytes()).unwrap_err();
            assert!(problem.starts_with("dark text must be"), "{problem}");
        }
        assert!(Theme::parse(br##"{"light":{"danger":"#000000"}}"##).is_err());
        let logo = |bytes: &[u8]| {
            let json = format!(r#"{{"logo":"{}"}}"#, BASE64.encode(bytes));
            Theme::parse(json.as_bytes())
        };
        assert!(logo(PNG).is_ok());
        let svg = logo(b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap_err();
        assert!(svg.contains("PNG, JPEG or WebP"), "{svg}");
        let large = [PNG, &vec![0; LOGO_MOST]].concat();
        assert!(logo(&large).unwrap_err().contains("at most 200 kB"));
    }

    #[test]
    fn cards_and_rows_follow_other_colors_until_chosen() {
        let json = br##"{"light":{"background":"#111111","rowEven":"#222222"}}"##;
        let css = Theme::parse(json).unwrap().css();
        for (name, light) in [
            ("card", "#111111"),
            ("header", "#111111"),
            ("row-odd", "#111111"),
            ("row-even", "#222222"),
        ] {
            let line = format!("--theme-{name}: light-dark({light}, #16161a);");
            assert!(css.contains(&line), "{css}");
        }
    }

    #[test]
    fn sizes_are_percentages_within_limits() {
        for json in [r#"{"sizes":{"text":74}}"#, r#"{"sizes":{"margin":201}}"#] {
            let problem = Theme::parse(json.as_bytes()).unwrap_err();
            assert!(problem.contains("percent"), "{problem}");
        }
        let theme = Theme::parse(br#"{"sizes":{"text":125,"padding":50}}"#).unwrap();
        let css = theme.css();
        assert!(css.contains("--theme-padding: 0.5;"), "{css}");
        assert!(css.contains("--theme-margin: 1;"), "{css}");
        assert!(css.contains("font-size: 125%;"), "{css}");
        assert!(theme.page_css("").contains("font-size: 125%;"));
        assert_eq!(Theme::read(&theme.stored().unwrap()).0, theme);
        assert!(!Theme::default().css().contains("font-size"));
        assert_eq!(Theme::default().page_css(""), "");
    }

    #[test]
    fn colors_that_are_not_chosen_have_defaults() {
        let theme = Theme::parse(br##"{"dark":{"onAccent":"#000000"}}"##).unwrap();
        let css = theme.css();
        assert!(
            css.contains("--theme-on-accent: light-dark(#ffffff, #000000);"),
            "{css}"
        );
        assert!(
            css.contains("--theme-accent: light-dark(#2950c7, #8fa8ff);"),
            "{css}"
        );
        assert_eq!(Theme::default().stored().unwrap(), StoredTheme::default());
    }

    #[test]
    fn pages_get_only_what_was_chosen() {
        assert_eq!(Theme::default().page_css(""), "");
        let theme = Theme::parse(br##"{"dark":{"background":"#000000","panel":"#111111"}}"##);
        let css = theme.unwrap().page_css("");
        assert_eq!(
            css,
            ":root {\n  --theme-background: light-dark(Canvas, #000000);\n}\n"
        );
    }

    #[test]
    fn the_app_takes_both_colors_of_a_pair() {
        let chosen = br##"{"light":{"onAccent":"#000000","text":"#222222"}}"##;
        let theme = Theme::parse(chosen).unwrap();
        let css = theme.page_css(":root { --accent : #0f766e; }");
        assert!(
            !css.contains("accent") && css.contains("--theme-text"),
            "{css}"
        );
        // Using a color does not set it.
        let css = theme.page_css("a { color: var(--accent); border-color: var(--text, red) }");
        assert!(
            css.contains("--theme-on-accent") && css.contains("--theme-text"),
            "{css}"
        );
    }

    #[test]
    fn what_is_stored_and_wrong_is_not_used() {
        let stored = StoredTheme {
            colors: Some(br#"{"light":{"text":"}"}}"#.to_vec()),
            logo: Some(b"<svg/>".to_vec()),
        };
        let (theme, problems) = Theme::read(&stored);
        assert_eq!(theme, Theme::default());
        assert_eq!(problems.len(), 2);
    }
}
