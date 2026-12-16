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
