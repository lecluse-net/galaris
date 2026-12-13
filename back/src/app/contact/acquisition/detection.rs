//! Offline extraction from visible current text. Earlier messages help the
//! owner decision, but are never scanned for fresh observations.
use std::{collections::{BTreeMap,BTreeSet},sync::LazyLock};
use regex::Regex;
use serde_json::{Value,json};
use unicode_normalization::UnicodeNormalization;

use super::super::{coordinates::clean_space,keys::{Kind,Observation},mail_key,phone_key::{self,NativePhone}};
use crate::core::editorial::fragment::{parse_fragment,Profile};

macro_rules! pattern {
    ($name:ident,$source:expr) => {
        static $name:LazyLock<Regex> = LazyLock::new(|| Regex::new($source).expect("Contact detector pattern"));
    }
}
pattern!(HTML,r"(?i)</?(?:p|div|span|br|a|ul|li|h[1-6]|blockquote|table|script|style)[\s/>]");
pattern!(EMAIL,r"[\w.!#$%&'*+/=?^\x60{|}~-]+@(?:[\w-]+\.)+[\w-]+");
pattern!(URL,r#"(?i)(?:https?://|\b(?:t\.me|telegram\.me|wa\.me|signal\.me|matrix\.to|discord\.com)/)[^\s<>"']+"#);
pattern!(MATRIX,r"@[\w.=/\-]+:[\w.\-]+(?::\d{1,5})?");
pattern!(LABEL,r"(?i)\b(?P<platform>telegram|signal|discord|matrix|whatsapp|one_?bot|nextcloud(?:[ \t]+talk)?)[ \t]*(?::|=|est\b|is\b)[ \t]*(?P<identity>\+?\d[\d ().\-]*\d|@?[\w.+#:/=\-]+)");
pattern!(HANDLE,r"(?i)\b(?:pseudo|identifiant|username|handle)[ \t]*(?::|=|est\b|is\b)?[ \t]*(?P<identity>@[\w.\-]{2,64})");
pattern!(PHONE,r"(?i)(?:[+＋]|\()?\d[\d \t\u{202f}\u{2009}\u{a0}().\-]*\d(?:[ \t]*(?:ext\.?|x|;ext=)[ \t]*\d+)?");
pattern!(REFERENCE,r"(?i)(?:facture|invoice|commande|order|siret|siren|iban|référence|reference|ref\.?|ticket)[ \t]*(?:n[°ºo.]?|number|numéro|numero)?[ \t]*[:#=\-]?[ \t]*$");
pattern!(FR,r"(?i)\b\d{1,5}(?:[ \t]*(?:bis|ter|[A-Z]))?[ \t]+(?:rue|avenue|av\.|boulevard|bd\.|chemin|route|impasse|allée|allee|place|quai|passage|voie|cours)[ \t]+\pL");
pattern!(EN,r"(?i)\b\d{1,5}[ \t]+(?:\pL[\w'’\-]*[ \t]+){1,6}(?:street\b|road\b|lane\b|avenue\b|boulevard\b|drive\b|way\b|st\.|rd\.)");
pattern!(ADDRESS,r"(?i)\b(?:adresse(?:[ \t]+postale)?|postal[ \t]+address|address)[ \t]*:[ \t]*");
pattern!(CITY,r"\b\d{4,6}[ \t]+\pL[\w'’\-]*");
pattern!(NEXT,r"(?i)(?:,[ \t]*|[ \t]+et[ \t]+)(?:e-?mail|tél(?:éphone)?|telephone|phone|mobile|telegram|signal|discord|whatsapp|contact)\b");
pattern!(CONTINUE,r"(?i)^(?:\d{4,6}\s+\S|b[âa]t(?:iment)?\b|appartement\b|appt\b|étage\b|etage\b|apt\b|suite\b|floor\b)");
pattern!(ABBREVIATION,r"(?i)\b(?:av|bd|st|rd)$");

static LINKS:LazyLock<Vec<(&str,Regex)>> = LazyLock::new(|| [
    ("telegram",r"(?:t\.me|telegram\.me)/(\w+)(?:[/?#].*)?"),
    ("discord",r"(?:www\.)?discord(?:app)?\.com/users/(\d+)(?:[/?#].*)?"),
    ("whatsapp",r"wa\.me/(\d+)(?:[/?#].*)?"),
    ("signal",r"signal\.me/#p/(\+\d+)"),
    ("matrix",r"matrix\.to/#/(@[\w.=/\-]+:[\w.\-]+(?::\d+)?)(?:\?.*)?"),
].into_iter().map(|(platform,pattern)| (platform,Regex::new(&format!(r"(?i)\A(?:https?://)?{pattern}\z")).unwrap())).collect());

pub(super) fn visible(text:&str) -> String {
    if HTML.is_match(text) && let Ok(raw) = parse_fragment(text,Profile::Document,true)
        && let Ok(visible) = raw.visible_text() {
        return visible;
    }
    text.to_owned()
}

fn prefix(text:&str, limit:usize) -> &str {
    &text[..text.char_indices().nth(limit).map_or(text.len(),|(i,_)|i)]
}

fn addresses(text:&str) -> Vec<(usize,usize)> {
    let starts = FR.find_iter(text).chain(EN.find_iter(text)).map(|m| m.start())
        .chain(ADDRESS.find_iter(text).map(|m| m.end())).collect::<BTreeSet<_>>();
    let mut result = Vec::new();
    let mut starts = starts.into_iter().peekable();
    let mut covered = 0;
    while let Some(start)=starts.next() {
        if start<covered {continue;}
        let candidate = prefix(&text[start..starts.peek().copied().unwrap_or(text.len())],500);
        let boundary = candidate.char_indices().find(|&(i,c)| matches!(c,';'|'!'|'?'|'\n') ||
            (c=='.' && candidate[i+1..].chars().next().is_none_or(char::is_whitespace)
                && !ABBREVIATION.is_match(&candidate[..i])));
        let candidate = &candidate[..boundary.map_or(candidate.len(),|(i,_)|i)];
        let candidate = &candidate[..NEXT.find(candidate).map_or(candidate.len(),|m|m.start())];
        if !(FR.is_match(candidate) || EN.is_match(candidate) || CITY.is_match(candidate)) {continue;}
        let mut end = start+candidate.len();
        for _ in 0..3 {
            let Some(after) = text[end..].strip_prefix('\n') else {break;};
            let line = prefix(after.split('\n').next().unwrap_or_default(),200);
            if !CONTINUE.is_match(line.trim()) || FR.is_match(line) {break;}
            end+=1+line.len();
        }
        let raw = text[start..end].trim_end_matches([' ','\t','\r',',']);
        covered=start+raw.len();
        result.push((start,covered));
    }
    result
}

fn overlap(ranges:&BTreeMap<usize,usize>,start:usize,end:usize) -> bool {
    ranges.range(..end).next_back().is_some_and(|(_,right)|start<*right)
}

pub(super) fn detect(text:&str, country:Option<&str>) -> Vec<Value> {
    let mut hits:BTreeMap<usize,Observation> = BTreeMap::new();
    let mut occupied = BTreeMap::new();
    let mut urls = BTreeMap::new();
    let mut add = |kind, start:usize, raw:&str, normalized:String, platform:Option<String>, region:Option<&str>| {
        let end = start+raw.len();
        if overlap(&occupied,start,end) || normalized.is_empty() {return;}
        let mut info = Observation {
            kind,value:raw.into(),normalized_value:normalized,platform,country:region.map(str::to_owned),
            start:0,end:raw.chars().count()
        };
        if kind==Kind::InstantMessaging {
            let Ok(key)=info.key(&NativePhone) else {return;};
            info.normalized_value=key.value;
            info.country=None;
        }
        hits.insert(start,info);
        occupied.insert(start,end);
    };
    for m in URL.find_iter(text) {
        urls.insert(m.start(),m.end());
        let raw=m.as_str().trim_end_matches(['.',',',';','!','?',')']);
        for (platform,pattern) in LINKS.iter() {
            if let Some(id) = pattern.captures(raw) {
                add(Kind::InstantMessaging,m.start(),raw,id[1].into(),Some((*platform).into()),country);
                break;
            }
        }
    }
    for m in MATRIX.find_iter(text) {
        if overlap(&urls,m.start(),m.end()) || text[..m.start()].ends_with(|c:char| c=='@'||c=='_'||c.is_alphanumeric()) {continue;}
        let raw = m.as_str().trim_end_matches(['.',',',';']);
        add(Kind::InstantMessaging,m.start(),raw,raw.into(),Some("matrix".into()),None);
    }
    for m in EMAIL.find_iter(text) {
        if overlap(&urls,m.start(),m.end()) || text[..m.start()].ends_with('@') {continue;}
        if let Some(address)=mail_key::coordinate(m.as_str()) {
            add(Kind::Email,m.start(),m.as_str(),address,None,None);
        }
    }
    for pattern in [&*LABEL,&*HANDLE] {
        for captures in pattern.captures_iter(text) {
            let m=captures.name("identity").unwrap();
            let raw=m.as_str().trim_end_matches(['.',',',';']);
            if overlap(&urls,m.start(),m.end()) || !raw.chars().any(char::is_alphanumeric)
                || matches!(raw.to_lowercase().as_str(),"@exec"|"@plan"|"@approve"|"@high"|"@standard"|"@work") {continue;}
            let platform=captures.name("platform").map(|p| p.as_str().to_lowercase().replace(' ',"_").replace("onebot","one_bot"));
            add(Kind::InstantMessaging,m.start(),raw,raw.into(),platform,country);
        }
    }
    for (start,end) in addresses(text) {
        let raw=&text[start..end];
        add(Kind::PostalAddress,start,raw,clean_space(&raw.nfkc().collect::<String>()),None,country);
    }
    for m in PHONE.find_iter(text) {
        let before=&text[..m.start()];
        let start=before.char_indices().rev().nth(49).map_or(0,|(i,_)|i);
        if overlap(&urls,m.start(),m.end()) || REFERENCE.is_match(&before[start..]) {continue;}
        let raw=m.as_str();
        let normal=raw.replace(['\u{202f}','\u{2009}','\u{a0}']," ");
        if let Some(number)=phone_key::normalize(&normal,country) {
            let region=phone_key::country(&number,country);
            add(Kind::Phone,m.start(),raw,number,None,region);
        }
    }
    let (mut bytes,mut chars)=(0,0);
    hits.into_iter().map(|(start,mut info)|{
        chars+=text[bytes..start].chars().count();
        bytes=start;
        info.start=chars;
        info.end+=chars;
        json!(info)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dispatcher_corpus_preserves_literal_unicode_spans() {
        // Synthetic corpus from back-python/app/agent/tests/fixtures/contact_detection_cases.json.
        let cases:Vec<Value>=serde_json::from_str(include_str!("detection_cases.json")).unwrap();
        for case in cases {
            let text=case["text"].as_str().unwrap();
            let detected=detect(text,case["country"].as_str());
            let actual=detected.iter().map(|item|{
                let start=item["start"].as_u64().unwrap() as usize;
                let end=item["end"].as_u64().unwrap() as usize;
                assert_eq!(text.chars().skip(start).take(end-start).collect::<String>(),item["value"].as_str().unwrap());
                json!([item["type"],item["value"]])
            }).collect::<Vec<_>>();
            assert_eq!(json!(actual),case["expected"],"{}",case["id"]);
        }
    }
}
