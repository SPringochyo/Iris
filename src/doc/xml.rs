//! Small namespace-tolerant XML tree used by OOXML parsers. It keeps element
//! names, attributes and ordered children/text and can read entries from ZIP.

use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Clone, Debug, Default)]
pub struct XmlNode {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
    pub text: String,
}

impl XmlNode {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |child| child.name == name)
    }

    pub fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|child| child.name == name)
    }

    pub fn descendants<'a>(&'a self, name: &'a str) -> Vec<&'a XmlNode> {
        let mut out = Vec::new();
        self.collect_descendants(name, &mut out);
        out
    }

    fn collect_descendants<'a>(&'a self, name: &'a str, out: &mut Vec<&'a XmlNode>) {
        for child in &self.children {
            if child.name == name {
                out.push(child);
            }
            child.collect_descendants(name, out);
        }
    }

    pub fn all_text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        out.push_str(&self.text);
        for child in &self.children {
            child.collect_text(out);
        }
    }
}

pub fn local_name(bytes: &[u8]) -> String {
    let name = String::from_utf8_lossy(bytes);
    match name.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => name.into_owned(),
    }
}

pub fn parse(xml: &str) -> Result<XmlNode, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let mut node = XmlNode {
                    name: local_name(event.name().as_ref()),
                    ..XmlNode::default()
                };
                for attr in event.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    let value = attr
                        .unescape_value()
                        .map(|value| value.into_owned())
                        .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
                    node.attrs.push((key, value));
                }
                stack.push(node);
            }
            Ok(Event::Empty(event)) => {
                let mut node = XmlNode {
                    name: local_name(event.name().as_ref()),
                    ..XmlNode::default()
                };
                for attr in event.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    let value = attr
                        .unescape_value()
                        .map(|value| value.into_owned())
                        .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
                    node.attrs.push((key, value));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Ok(Event::End(_)) => {
                let Some(node) = stack.pop() else {
                    continue;
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Ok(Event::Text(event)) => {
                if let Some(node) = stack.last_mut() {
                    let raw = event.decode().unwrap_or_default();
                    let decoded = quick_xml::escape::unescape(&raw)
                        .map(|text| text.into_owned())
                        .unwrap_or_else(|_| raw.into_owned());
                    node.text.push_str(&decoded);
                }
            }
            Ok(Event::CData(event)) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&String::from_utf8_lossy(event.as_ref()));
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => return Err(format!("Ошибка XML: {err}")),
        }
    }

    root.ok_or_else(|| "Пустой XML-документ".to_string())
}

pub fn read_zip_text(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
) -> Result<Option<String>, String> {
    use std::io::Read;
    let Ok(mut file) = archive.by_name(name) else {
        return Ok(None);
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|err| format!("Ошибка чтения {name}: {err}"))?;
    Ok(Some(match String::from_utf8(data) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }))
}

pub fn read_zip_bytes(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let Ok(mut file) = archive.by_name(name) else {
        return Ok(None);
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|err| format!("Ошибка чтения {name}: {err}"))?;
    Ok(Some(data))
}

pub fn core_properties(
    archive: &mut zip::ZipArchive<std::fs::File>,
) -> (Option<String>, Option<String>) {
    let Some(xml) = read_zip_text(archive, "docProps/core.xml").ok().flatten() else {
        return (None, None);
    };
    let Ok(root) = parse(&xml) else {
        return (None, None);
    };
    let mut title = None;
    let mut author = None;
    collect_core(&root, &mut title, &mut author);
    (title, author)
}

fn collect_core(node: &XmlNode, title: &mut Option<String>, author: &mut Option<String>) {
    match node.name.as_str() {
        "title" if title.is_none() => {
            let text = node.all_text().trim().to_string();
            if !text.is_empty() {
                *title = Some(text);
            }
        }
        "creator" if author.is_none() => {
            let text = node.all_text().trim().to_string();
            if !text.is_empty() {
                *author = Some(text);
            }
        }
        _ => {}
    }
    for child in &node.children {
        collect_core(child, title, author);
    }
}
