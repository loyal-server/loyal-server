//! `client/index.html`. The scripts and style sheets it names are what gets
//! built, as in other bundlers.

use std::collections::BTreeMap;

use lol_html::html_content::{ContentType, Element};
use lol_html::{RewriteStrSettings, element, rewrite_str};

use crate::assets::is_relative;

/// Elements that may show a file of the project, and the attribute naming it.
const LINKS: &[(&str, &str)] = &[
    ("link", "href"),
    ("img", "src"),
    ("source", "src"),
    ("video", "src"),
    ("video", "poster"),
    ("audio", "src"),
];

#[derive(Debug, Default, PartialEq)]
pub struct Links {
    pub scripts: Vec<String>,
    pub styles: Vec<String>,
    pub assets: Vec<String>,
}

fn add(list: &mut Vec<String>, link: String) {
    if !list.contains(&link) {
        list.push(link);
    }
}

fn is_style(element: &Element) -> bool {
    let rel = element.get_attribute("rel").unwrap_or_default();
    rel.split_ascii_whitespace()
        .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
}

/// Links to files of the project.
pub fn links(html: &str) -> Result<Links, String> {
    let mut links = Links::default();
    let mut heads = 0;
    let visit = |element: &mut Element| {
        let tag = element.tag_name();
        if tag == "head" {
            heads += 1;
        }
        if tag == "script"
            && let Some(link) = element
                .get_attribute("src")
                .filter(|link| is_relative(link))
        {
            if element.get_attribute("type").as_deref() != Some("module") {
                return Err(format!("<script src=\"{link}\"> needs type=\"module\"").into());
            }
            add(&mut links.scripts, link);
        }
        for (_, attribute) in LINKS.iter().filter(|(name, _)| *name == tag) {
            let Some(link) = element.get_attribute(attribute) else {
                continue;
            };
            if is_relative(&link) {
                let list = match tag == "link" && is_style(element) {
                    true => &mut links.styles,
                    false => &mut links.assets,
                };
                add(list, link);
            }
        }
        Ok(())
    };
    let settings = RewriteStrSettings::new().append_element_content_handler(element!("*", visit));
    rewrite_str(html, settings).map_err(|error| error.to_string())?;
    if heads != 1 {
        return Err("it needs one <head>".into());
    }
    Ok(links)
}

/// Replaces links by what was built. All style sheets became one, which goes at
/// the end of the head.
pub fn rewrite(
    html: &str,
    urls: &BTreeMap<String, String>,
    style: Option<&str>,
) -> Result<String, String> {
    let visit = |element: &mut Element| {
        let tag = element.tag_name();
        if tag == "head"
            && let Some(style) = style
        {
            let link = format!("<link rel=\"stylesheet\" href=\"{style}\">");
            element.append(&link, ContentType::Html);
        }
        if tag == "link" && is_style(element) {
            let link = element.get_attribute("href").unwrap_or_default();
            if is_relative(&link) {
                element.remove();
                return Ok(());
            }
        }
        let script = [("script", "src")];
        for (_, attribute) in (LINKS.iter().chain(&script)).filter(|(name, _)| *name == tag) {
            let link = element.get_attribute(attribute);
            if let Some(url) = link.and_then(|link| urls.get(&link)) {
                element.set_attribute(attribute, url)?;
            }
        }
        Ok(())
    };
    let settings = RewriteStrSettings::new().append_element_content_handler(element!("*", visit));
    rewrite_str(html, settings).map_err(|error| error.to_string())
}

/// Something in a page that browsers refuse unless the config allows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Need {
    /// A script in the page itself, which is always refused.
    Inline(String),
    /// A file of another site, with the config's list that it must be in.
    Site(&'static str, String),
}

/// Scripts can still load more, so this finds only the obvious.
pub fn needs(html: &str) -> Result<Vec<Need>, String> {
    let mut needs = Vec::new();
    let visit = |element: &mut Element| {
        let tag = element.tag_name();
        for attribute in element.attributes() {
            let (name, value) = (attribute.name(), attribute.value());
            if name.starts_with("on") {
                needs.push(Need::Inline(format!("<{tag} {name}=...>")));
            }
            if value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("javascript:")
            {
                needs.push(Need::Inline(format!("<{tag} {name}=\"javascript:...\">")));
            }
        }
        let source = element.get_attribute("src");
        if tag == "script" && source.is_none() {
            let kind = element.get_attribute("type").unwrap_or_default();
            let kind = kind.trim().to_ascii_lowercase();
            // All other types are only data.
            let runs = matches!(
                kind.as_str(),
                "" | "module" | "importmap" | "speculationrules"
            );
            if runs || kind.ends_with("javascript") {
                needs.push(Need::Inline("<script> without src".into()));
            }
        }
        let (list, link) = match tag.as_str() {
            "script" => ("scripts", source),
            "link" if is_style(element) => ("styles", element.get_attribute("href")),
            "img" => ("images", source),
            "video" | "audio" => ("media", source),
            "iframe" => ("frames", source),
            _ => return Ok(()),
        };
        let link = link.unwrap_or_default();
        let link = match link.strip_prefix("//") {
            Some(rest) => format!("https://{rest}"),
            None => link,
        };
        if let Some((scheme @ ("http" | "https"), rest)) = link.split_once("://") {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let site = format!("{scheme}://{}", host.to_ascii_lowercase());
            needs.push(Need::Site(list, site));
        }
        Ok(())
    };
    let settings = RewriteStrSettings::new().append_element_content_handler(element!("*", visit));
    rewrite_str(html, settings).map_err(|error| error.to_string())?;
    Ok(needs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_browsers_refuse() {
        let page = r#"<head><script src="/_app/a.js" type="module"></script>
            <script type="application/json">{}</script><script>a()</script><script type="MODULE"></script>
            <script src="https://A.example/b/c.js?d"></script><script src="//b.example"></script>
            <link rel="stylesheet" href="https://c.example/d.css"><link rel="icon" href="https://d.example/e">
            <style>p {}</style></head><body onload="a()"><a href=" JavaScript:a()">a</a>
            <a href="https://e.example">b</a><img src="data:,"><img src="/a.png"><iframe src="https://f.example#a"></iframe>"#;
        let inline = |text: &str| Need::Inline(text.into());
        let site = |list, site: &str| Need::Site(list, site.into());
        assert_eq!(
            needs(page).unwrap(),
            [
                inline("<script> without src"),
                inline("<script> without src"),
                site("scripts", "https://a.example"),
                site("scripts", "https://b.example"),
                site("styles", "https://c.example"),
                inline("<body onload=...>"),
                inline("<a href=\"javascript:...\">"),
                site("frames", "https://f.example"),
            ]
        );
    }
}
