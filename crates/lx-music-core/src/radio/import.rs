//! Offline conversion of full-source and matching exports. Conversion is not a live-stream check.
use super::binary::Record;
use super::classifier::{is_domestic_station, resolve_domestic_province};
use super::models::{RadioCatalogEntry, RadioCategory as Cat, RadioStation};
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const BUNDLE_REVISION: &str = include_str!("../../assets/radio-catalog.version");
pub const POLICY_VERSION: &str = "exclude-africa-middle-east-arabic-session-v4";

#[derive(Deserialize)]
struct SourceRow {
    id: u32,
    name: String,
    root: String,
    path: Vec<String>,
    matched: bool,
    rb_name: Option<String>,
    url: Option<String>,
    stationuuid: Option<String>,
    countrycode: Option<String>,
    language: Option<String>,
    codec: Option<String>,
    bitrate: Option<u32>,
}

#[derive(Deserialize, Default)]
struct Label {
    name: String,
    #[serde(default)]
    entries: Vec<RadioCatalogEntry>,
    #[serde(default)]
    paths: Vec<(String, String, u32)>,
    #[serde(default)]
    countrycode: String,
    #[serde(default)]
    language: String,
}

#[derive(Debug, Default, Serialize)]
pub struct ImportReport {
    pub rows: usize,
    pub unmatched: usize,
    pub rejected: Vec<(u32, String)>,
    pub duplicates: usize,
    pub chinese_names: usize,
    pub excluded_region: usize,
    pub excluded_arabic: usize,
    pub unsupported_urls: usize,
    pub temporary_urls: usize,
    pub missing_names: usize,
    pub unknown_country: usize,
    pub unknown_language: usize,
}

fn temporary_route(url: &reqwest::Url) -> bool {
    url.query_pairs().any(|(name, _)| {
        name.eq_ignore_ascii_case("wsSession") || name.eq_ignore_ascii_case("wsIPSercert")
    })
}

pub fn parse_export(json: &str, labels: &str) -> anyhow::Result<(Vec<Record>, ImportReport)> {
    ensure!(
        json.len() <= 16 * 1024 * 1024 && labels.len() <= 8 * 1024 * 1024,
        "电台导入文件过大"
    );
    let shape: Vec<serde_json::Value> = serde_json::from_str(json)?;
    if shape.first().is_some_and(|r| r.get("urls").is_some()) {
        drop(shape);
        return parse_full(json, labels);
    }
    drop(shape);
    let rows: Vec<SourceRow> = serde_json::from_str(json)?;
    let labels: BTreeMap<u32, Label> = serde_json::from_str(labels)?;
    let mut report = ImportReport {
        rows: rows.len(),
        ..Default::default()
    };
    let mut records: BTreeMap<String, Record> = BTreeMap::new();
    for row in rows {
        if !row.matched {
            report.unmatched += 1;
            continue;
        }
        let url = row.url.as_deref().unwrap_or("").trim();
        let id = row.stationuuid.as_deref().unwrap_or("").trim();
        let code = row
            .countrycode
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_uppercase();
        let group = row.path.first().map(String::as_str).unwrap_or("");
        let rb_name = row.rb_name.as_deref().unwrap_or("").trim();
        if excluded_region(&code) || matches!(group, "South Africa" | "Iran" | "Israel" | "Turkey")
        {
            report.excluded_region += 1;
            continue;
        }
        if is_arabic(row.language.as_deref().unwrap_or("")) {
            report.excluded_arabic += 1;
            continue;
        }
        let reason = if uuid::Uuid::parse_str(id).is_err() {
            Some("缺少有效的稳定 UUID")
        } else if !reqwest::Url::parse(url)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        {
            Some("缺少有效的 HTTP(S) 地址")
        } else if reqwest::Url::parse(url).is_ok_and(|u| temporary_route(&u)) {
            report.temporary_urls += 1;
            Some("仅有临时会话线路")
        } else if row.root == "China" && group != "Internet" && !code.is_empty() && code != "CN" {
            Some("国内省份与匹配国家冲突")
        } else if rb_name.contains("停播") || rb_name.to_lowercase().contains("off air") {
            Some("匹配结果标明停播")
        } else {
            None
        };
        if let Some(reason) = reason {
            report.rejected.push((row.id, reason.into()));
            continue;
        }
        let label = labels.get(&row.id);
        let name = label
            .map(|l| l.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(if rb_name.is_empty() {
                row.name.trim()
            } else {
                rb_name
            });
        let domestic = is_domestic_station(&code, "");
        let state = if domestic && row.root == "China" {
            domestic_group(group).to_string()
        } else {
            String::new()
        };
        let province = if domestic {
            resolve_domestic_province(&state, name, "").to_string()
        } else {
            String::new()
        };
        let station = RadioStation {
            uuid: id.into(),
            name: name.into(),
            url: url.into(),
            country: country_name(&code).into(),
            country_code: code,
            state,
            province,
            language: row.language.unwrap_or_default(),
            codec: row.codec.filter(|c| c != "UNKNOWN").unwrap_or_default(),
            bitrate: row.bitrate.unwrap_or(0),
            is_domestic: domestic,
            ..Default::default()
        };
        let existed = records.contains_key(id);
        let record = records.entry(id.into()).or_insert_with(|| Record {
            station,
            curated: Vec::new(),
            user_curated: false,
        });
        if existed {
            report.duplicates += 1;
        }
        if let Some(label) = label {
            if label.name.chars().any(is_han) && !record.station.name.chars().any(is_han) {
                record.station.name = label.name.clone();
            }
        }
        let mut entries = label.map(|l| l.entries.clone()).unwrap_or_default();
        entries.extend(mapped_entry(&row.root, group, row.id));
        if let Some(label) = label {
            for (root, group, position) in &label.paths {
                entries.extend(mapped_entry(root, group, *position));
            }
        }
        for mut entry in entries {
            // Foreign matches in the old "Internet" folder retain their actual country.
            if entry.category == Cat::Domestic && !domestic {
                continue;
            }
            if entry.category == Cat::Foreign {
                if domestic || matches!(record.station.country_code.as_str(), "HK" | "MO" | "TW") {
                    continue;
                }
                entry.group = record.station.country.clone();
            }
            if entry.group == "印度音乐" {
                entry.group = "独立音乐".into();
            }
            if let Some(old) = record
                .curated
                .iter_mut()
                .find(|e| e.category == entry.category && e.group == entry.group)
            {
                old.position = old.position.min(entry.position);
            } else {
                record.curated.push(entry);
            }
        }
        // A domestic row may have first appeared under recommendation or a genre.
        if domestic && row.root == "China" {
            record.station.state = domestic_group(group).into();
            record.station.province =
                resolve_domestic_province(&record.station.state, &record.station.name, "").into();
        }
    }
    let records: Vec<_> = records.into_values().collect();
    report.chinese_names = records
        .iter()
        .filter(|r| r.station.name.chars().any(is_han))
        .count();
    Ok((records, report))
}

fn is_han(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PathValue {
    Text(String),
    Parts(Vec<String>),
}
impl Default for PathValue {
    fn default() -> Self {
        Self::Text(String::new())
    }
}
impl PathValue {
    fn parts(&self) -> Vec<&str> {
        match self {
            Self::Text(s) => s
                .split(';')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect(),
            Self::Parts(parts) => parts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct FullRow {
    id: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    root: String,
    #[serde(default)]
    path: PathValue,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    primary_url: String,
    #[serde(default)]
    countrycode: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    bitrate: u32,
    #[serde(default)]
    entries: Option<Vec<RadioCatalogEntry>>,
}

fn parse_full(json: &str, labels: &str) -> anyhow::Result<(Vec<Record>, ImportReport)> {
    let rows: Vec<FullRow> = serde_json::from_str(json)?;
    let labels: BTreeMap<u32, Label> = serde_json::from_str(labels)?;
    let mut records = BTreeMap::<u32, Record>::new();
    let mut report = ImportReport {
        rows: rows.len(),
        ..Default::default()
    };
    for row in rows {
        ensure!(row.id > 0, "电台 ID 必须为正整数");
        let label = labels.get(&row.id);
        let name = if row.name.trim().is_empty() {
            label.map(|l| l.name.trim()).unwrap_or("")
        } else {
            row.name.trim()
        };
        let paths = row.path.parts();
        let language = if row.language.trim().is_empty() {
            label.map(|l| l.language.as_str()).unwrap_or("")
        } else {
            row.language.trim()
        };
        let supplied_geography = row.entries.as_ref().is_some_and(|entries| {
            entries
                .iter()
                .any(|e| matches!(e.category, Cat::Domestic | Cat::Foreign))
        }) || row.root.contains("国内电台")
            || row.root.contains("国外电台");
        let supplied_code = if row.countrycode.trim().is_empty() && !supplied_geography {
            label.map(|l| l.countrycode.as_str()).unwrap_or("")
        } else {
            row.countrycode.trim()
        };
        let mut entries = Vec::new();
        if let Some(label) = label.filter(|_| row.entries.is_none()) {
            entries.extend(label.entries.clone());
            for (root, group, position) in &label.paths {
                entries.extend(mapped_entry(root, group, *position));
            }
        }
        // Source paths replace fallback membership in each explicitly supplied dimension.
        entries.retain(|entry| {
            !row.root.contains(entry.category.label())
                && !(supplied_geography && matches!(entry.category, Cat::Domestic | Cat::Foreign))
        });
        if row.entries.is_none() && row.root.contains("推荐电台") {
            entries.push(RadioCatalogEntry {
                category: Cat::Recommended,
                group: String::new(),
                position: row.id,
            });
        }
        for path in &paths {
            if row.entries.is_some() {
                break;
            }
            let category = if row.root.contains("国内电台")
                && super::catalog::DOMESTIC_GROUPS.contains(path)
            {
                Some(Cat::Domestic)
            } else if row.root.contains("精选综合")
                && super::catalog::COMPREHENSIVE_GROUPS.contains(path)
            {
                Some(Cat::Comprehensive)
            } else if row.root.contains("国外电台") && country_code(path).is_some() {
                Some(Cat::Foreign)
            } else if row.root.contains("流派电台")
                && country_code(path).is_none()
                && !super::catalog::DOMESTIC_GROUPS.contains(path)
            {
                Some(Cat::Genres)
            } else {
                None
            };
            if let Some(category) = category {
                entries.push(RadioCatalogEntry {
                    category,
                    group: (*path).into(),
                    position: row.id,
                });
            }
        }
        // An explicit entries array is authoritative, including an empty one.
        if let Some(explicit) = &row.entries {
            entries = explicit.clone();
        }
        let country_codes: Vec<_> = entries
            .iter()
            .filter(|e| e.category == Cat::Foreign)
            .filter_map(|e| country_code(&e.group))
            .collect();
        let code = if !supplied_code.is_empty() {
            supplied_code.to_ascii_uppercase()
        } else if let Some(code) = country_codes.first() {
            (*code).into()
        } else if entries.iter().any(|e| e.category == Cat::Domestic) {
            if entries
                .iter()
                .any(|e| e.category == Cat::Domestic && e.group == "台湾")
            {
                "TW".into()
            } else if entries
                .iter()
                .any(|e| e.category == Cat::Domestic && e.group == "港澳")
            {
                "HK".into()
            } else {
                "CN".into()
            }
        } else {
            String::new()
        };
        if excluded_region(&code)
            || supplied_code.is_empty() && country_codes.iter().any(|c| excluded_region(c))
        {
            report.excluded_region += 1;
            continue;
        }
        if is_arabic(language) || is_arabic(name) || paths.iter().any(|p| is_arabic(p)) {
            report.excluded_arabic += 1;
            continue;
        }
        if name.is_empty() {
            report.missing_names += 1;
            report
                .rejected
                .push((row.id, "缺少台名及可用的 ID 名称映射".into()));
            continue;
        }
        let mut urls = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut temporary = false;
        for raw in std::iter::once(&row.primary_url).chain(&row.urls) {
            let raw = raw.trim();
            if raw.is_empty() || !seen.insert(raw) {
                continue;
            }
            match reqwest::Url::parse(raw) {
                Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {
                    if temporary_route(&url) {
                        temporary = true;
                        report.temporary_urls += 1;
                    } else {
                        urls.push(raw.to_string());
                    }
                }
                _ => report.unsupported_urls += 1,
            }
        }
        // Explicit media/playlist links precede known station landing pages.
        urls.sort_by_key(|url| is_landing_page(url));
        if urls.is_empty() {
            report.unmatched += 1;
            let reason = if temporary {
                "仅有临时会话线路"
            } else {
                "无 HTTP(S) 播放线路"
            };
            report.rejected.push((row.id, reason.into()));
            continue;
        }
        ensure!(urls.len() <= 33, "电台 {} 的备用线路超过 32 条", row.id);
        let domestic = is_domestic_station(&code, "");
        if !row.countrycode.trim().is_empty() {
            let in_domestic_catalog = domestic || matches!(code.as_str(), "HK" | "MO" | "TW");
            entries.retain(|entry| match entry.category {
                Cat::Domestic => in_domestic_catalog,
                Cat::Foreign => !in_domestic_catalog,
                _ => true,
            });
            for entry in &mut entries {
                if entry.category == Cat::Foreign && country_code(&entry.group).is_some() {
                    entry.group = country_name(&code).into();
                }
            }
        }
        let province = entries
            .iter()
            .find(|e| {
                e.category == Cat::Domestic
                    && !matches!(e.group.as_str(), "国广" | "央广" | "央视" | "网络" | "其他")
            })
            .map(|e| e.group.clone())
            .unwrap_or_else(|| {
                if domestic {
                    resolve_domestic_province("", name, "").into()
                } else {
                    String::new()
                }
            });
        let tags = entries
            .iter()
            .filter(|e| matches!(e.category, Cat::Genres | Cat::Comprehensive))
            .map(|e| e.group.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(",");
        // The namespace + source ID survives URL/name changes and does not collapse distinct stations by URL.
        let station = RadioStation {
            uuid: format!("cradio:{}", row.id),
            name: name.into(),
            url: urls.remove(0),
            alternate_urls: urls,
            country: country_name(&code).into(),
            country_code: code.clone(),
            state: province.clone(),
            province,
            language: language.into(),
            codec: row.codec,
            bitrate: row.bitrate,
            tags,
            is_domestic: domestic,
            ..Default::default()
        };
        if code.is_empty() {
            report.unknown_country += 1;
        }
        if language.is_empty() {
            report.unknown_language += 1;
        }
        for entry in &mut entries {
            if entry.category == Cat::Foreign {
                if let Some(code) = country_code(&entry.group) {
                    entry.group = country_name(code).into();
                } else {
                    entry.group = match entry.group.as_str() {
                        "Chinese" => "华语",
                        "Religion" => "宗教",
                        "Miscellaneous" => "其他",
                        value => value,
                    }
                    .into();
                }
            }
            if entry.category == Cat::Genres && entry.group == "印度音乐" {
                entry.group = "独立音乐".into();
            }
            super::binary::validate_entry(entry)?;
        }
        let record = if let Some(record) = records.get_mut(&row.id) {
            report.duplicates += 1;
            for url in std::iter::once(&station.url).chain(&station.alternate_urls) {
                if *url != record.station.url && !record.station.alternate_urls.contains(url) {
                    record.station.alternate_urls.push(url.clone());
                }
            }
            record
        } else {
            records.entry(row.id).or_insert(Record {
                station,
                curated: Vec::new(),
                user_curated: false,
            })
        };
        for entry in entries {
            if let Some(old) = record
                .curated
                .iter_mut()
                .find(|e| e.category == entry.category && e.group == entry.group)
            {
                old.position = old.position.min(entry.position);
            } else {
                record.curated.push(entry);
            }
        }
    }
    let records: Vec<_> = records.into_values().collect();
    report.chinese_names = records
        .iter()
        .filter(|r| r.station.name.chars().any(is_han))
        .count();
    Ok((records, report))
}

fn is_landing_page(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.host_str() == Some("apppc.cnr.cn")
            || url.path().ends_with(".html")
            || url.path().ends_with(".htm")
    })
}

fn country_code(name: &str) -> Option<&'static str> {
    const CODES: &[&str] = &[
        "CN", "US", "GB", "DE", "FR", "CH", "CA", "AU", "AR", "IT", "RU", "NL", "BR", "PL", "ES",
        "GR", "ID", "PH", "DK", "LB", "TR", "SE", "LV", "JP", "EE", "PT", "AT", "MY", "CO", "CL",
        "CZ", "ZA", "HU", "IE", "AS", "BE", "IN", "UG", "IL", "PE", "MT", "AF", "AE", "UA", "VC",
        "KR", "BO", "DM", "EG", "UM", "NO", "LT", "ZM", "HN", "VN", "SG", "GH", "MX", "AO", "CR",
        "IR", "RO", "FI", "SN", "HR", "KP", "SK", "BG", "KE", "NG", "AZ", "TW", "HK", "MO", "NZ",
        "KG", "KZ", "TH", "BY", "MD", "RS", "VA", "BN", "SA", "IQ", "SY", "JO", "PS", "KW", "QA",
        "OM", "BH", "YE", "CY",
    ];
    if let Some(code) = CODES
        .iter()
        .find(|code| **code == name || country_name(code) == name)
    {
        return Some(code);
    }
    Some(match name {
        "USA" | "USAPicked" | "United States" => "US",
        "United Kingdom" => "GB",
        "Germany" => "DE",
        "France" => "FR",
        "Switzerland" => "CH",
        "Canada" => "CA",
        "Australia" => "AU",
        "Argentina" => "AR",
        "Italy" => "IT",
        "Russia" => "RU",
        "Netherlands" => "NL",
        "Brazil" => "BR",
        "Poland" => "PL",
        "Spain" => "ES",
        "Philippines" => "PH",
        "Denmark" => "DK",
        "Turkey" => "TR",
        "Sweden" => "SE",
        "Latvia" => "LV",
        "Japan" => "JP",
        "Portugal" => "PT",
        "Austria" => "AT",
        "Malaysia" => "MY",
        "South Africa" => "ZA",
        "Ireland" => "IE",
        "Belgium" => "BE",
        "Israel" => "IL",
        "Ukraine" => "UA",
        "Korea" => "KR",
        "Norway" => "NO",
        "Viet Nam" => "VN",
        "Singapore" => "SG",
        "Mexico" => "MX",
        "Iran" => "IR",
        "Romania" => "RO",
        "Bulgaria" => "BG",
        "New Zealand" => "NZ",
        "Kyrgyzstan" => "KG",
        "Kazakhstan" => "KZ",
        "Thailand" => "TH",
        "Belarus" => "BY",
        "Moldova" => "MD",
        "Serbia" => "RS",
        "Vatican City" => "VA",
        "Brunei" => "BN",
        _ => return None,
    })
}

// Africa (including territories) and the Middle East, including Turkey/Cyprus/Iran.
pub(crate) fn excluded_region(code: &str) -> bool {
    matches!(
        code,
        "DZ" | "AO"
            | "BJ"
            | "BW"
            | "BF"
            | "BI"
            | "CV"
            | "CM"
            | "CF"
            | "TD"
            | "KM"
            | "CG"
            | "CD"
            | "DJ"
            | "EG"
            | "GQ"
            | "ER"
            | "SZ"
            | "ET"
            | "GA"
            | "GM"
            | "GH"
            | "GN"
            | "GW"
            | "CI"
            | "KE"
            | "LS"
            | "LR"
            | "LY"
            | "MG"
            | "MW"
            | "ML"
            | "MR"
            | "MU"
            | "MA"
            | "MZ"
            | "NA"
            | "NE"
            | "NG"
            | "RW"
            | "ST"
            | "SN"
            | "SC"
            | "SL"
            | "SO"
            | "ZA"
            | "SS"
            | "SD"
            | "TZ"
            | "TG"
            | "TN"
            | "UG"
            | "ZM"
            | "ZW"
            | "RE"
            | "YT"
            | "EH"
            | "SH"
            | "IO"
            | "AE"
            | "BH"
            | "CY"
            | "IR"
            | "IQ"
            | "IL"
            | "JO"
            | "KW"
            | "LB"
            | "OM"
            | "PS"
            | "QA"
            | "SA"
            | "SY"
            | "TR"
            | "YE"
    )
}

pub(crate) fn is_arabic(language: &str) -> bool {
    let lower = language.to_lowercase();
    lower.contains("arabic")
        || lower.contains("عرب")
        || lower.contains("阿拉伯")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| matches!(part, "ar" | "ara"))
}

fn mapped_entry(root: &str, group: &str, position: u32) -> Option<RadioCatalogEntry> {
    let (category, group) = match root {
        "Recommended" => (Cat::Recommended, ""),
        "China" => (Cat::Domestic, domestic_group(group)),
        "Multi-national" => (Cat::Foreign, group),
        "Compositive" => (
            Cat::Comprehensive,
            match group {
                "Music & Entertainment" => "音乐娱乐",
                "NewsGeneral" => "新闻综合",
                "Finance & Economic" => "财经经济",
                "Storytelling & Crosstalk" => "评书相声",
                "Opera" => "曲艺戏曲",
                "Sports & Education" => "文体教育",
                "Traffic & City" => "交通城市",
                "CRI & CNR" => "国家电台",
                "State & City" => "地方电台",
                _ => return None,
            },
        ),
        "Genre" => (
            Cat::Genres,
            match group {
                "80s" => "80 年代音乐",
                "Adult Rock" => "成人摇滚",
                "Adult Hits" => "成人音乐广播",
                "Big Band" => "大乐队",
                "Soundtracks + Musicals" => "电影原声带 + 音乐剧",
                "Urban/Modern R&B" => "都市/现代 R&B",
                "Public Radio" => "公共广播",
                "Classic R&B" => "古典 R&B",
                "Classic Rock" => "古典摇滚",
                "Classical" => "古典音乐",
                "International" => "国际音乐",
                "Oldies" => "怀旧音乐",
                "Christian Hits" => "基督音乐",
                "Holiday" => "假日音乐",
                "Metal" => "金属乐",
                "Jazz" => "爵士",
                "Latin" => "拉丁音乐",
                "Blues" => "蓝调(布鲁斯)",
                "Reggae" => "雷鬼音乐",
                "Alternative Rock" => "另类摇滚",
                "Americana + Roots" => "美式现代摇滚 + 民间乡村音乐",
                "Top 40" => "排行榜前 40 位",
                "Miscellaneous" => "其他",
                "Soft Rock" => "轻柔摇滚",
                "Smooth Jazz" => "抒情爵士",
                "Rap + Hip Hop" => "说唱 + 嘻哈音乐",
                "Sports" => "体育运动",
                "Dance + Electronica" => "舞蹈 + 电子音乐",
                "Comedy" => "喜剧",
                "Country" => "乡村音乐",
                "New Age" => "新世纪音乐",
                "News + Talk" => "新闻 + 脱口秀",
                "Rock" => "摇滚",
                "Indie" => "独立音乐",
                "Religious" => "宗教音乐",
                _ => return None,
            },
        ),
        _ => return None,
    };
    Some(RadioCatalogEntry {
        category,
        group: group.into(),
        position,
    })
}

fn domestic_group(group: &str) -> &str {
    match group {
        "CRI" => "国广",
        "CNR" => "央广",
        "CCTV" => "央视",
        "Internet" => "网络",
        "Anhui" => "安徽",
        "Beijing" => "北京",
        "Chongqing" => "重庆",
        "Fujian" => "福建",
        "Gansu" => "甘肃",
        "Guangdong" => "广东",
        "Guangxi" => "广西",
        "Guizhou" => "贵州",
        "Hainan" => "海南",
        "Hebei" => "河北",
        "Henan" => "河南",
        "Heilongjiang" => "黑龙江",
        "Hubei" => "湖北",
        "Hunan" => "湖南",
        "Jilin" => "吉林",
        "Jiangsu" => "江苏",
        "Jiangxi" => "江西",
        "Liaoning" => "辽宁",
        "Inner Mongolia" => "内蒙古",
        "Ningxia" => "宁夏",
        "Qinghai" => "青海",
        "Shandong" => "山东",
        "Shan1xi" => "山西",
        "Shan2xi" => "陕西",
        "Shanghai" => "上海",
        "Sichuan" => "四川",
        "Tianjin" => "天津",
        "Xizang" => "西藏",
        "Xinjiang" => "新疆",
        "Yunnan" => "云南",
        "Zhejiang" => "浙江",
        _ => "其他",
    }
}

fn country_name(code: &str) -> &str {
    match code {
        "CN" => "中国",
        "US" => "美国",
        "GB" => "英国",
        "DE" => "德国",
        "FR" => "法国",
        "CH" => "瑞士",
        "CA" => "加拿大",
        "AU" => "澳大利亚",
        "AR" => "阿根廷",
        "IT" => "意大利",
        "RU" => "俄罗斯",
        "NL" => "荷兰",
        "BR" => "巴西",
        "PL" => "波兰",
        "ES" => "西班牙",
        "GR" => "希腊",
        "ID" => "印度尼西亚",
        "PH" => "菲律宾",
        "DK" => "丹麦",
        "LB" => "黎巴嫩",
        "TR" => "土耳其",
        "SE" => "瑞典",
        "LV" => "拉脱维亚",
        "JP" => "日本",
        "EE" => "爱沙尼亚",
        "PT" => "葡萄牙",
        "AT" => "奥地利",
        "MY" => "马来西亚",
        "CO" => "哥伦比亚",
        "CL" => "智利",
        "CZ" => "捷克",
        "ZA" => "南非",
        "HU" => "匈牙利",
        "IE" => "爱尔兰",
        "AS" => "美属萨摩亚",
        "BE" => "比利时",
        "IN" => "印度",
        "UG" => "乌干达",
        "IL" => "以色列",
        "PE" => "秘鲁",
        "MT" => "马耳他",
        "AF" => "阿富汗",
        "AE" => "阿联酋",
        "UA" => "乌克兰",
        "VC" => "圣文森特和格林纳丁斯",
        "KR" => "韩国",
        "BO" => "玻利维亚",
        "DM" => "多米尼克",
        "EG" => "埃及",
        "UM" => "美国本土外小岛屿",
        "NO" => "挪威",
        "LT" => "立陶宛",
        "ZM" => "赞比亚",
        "HN" => "洪都拉斯",
        "VN" => "越南",
        "SG" => "新加坡",
        "GH" => "加纳",
        "MX" => "墨西哥",
        "AO" => "安哥拉",
        "CR" => "哥斯达黎加",
        "IR" => "伊朗",
        "RO" => "罗马尼亚",
        "FI" => "芬兰",
        "SN" => "塞内加尔",
        "HR" => "克罗地亚",
        "KP" => "朝鲜",
        "SK" => "斯洛伐克",
        "BG" => "保加利亚",
        "KE" => "肯尼亚",
        "NG" => "尼日利亚",
        "AZ" => "阿塞拜疆",
        "TW" => "台湾",
        "HK" => "香港",
        "MO" => "澳门",
        "NZ" => "新西兰",
        "KG" => "吉尔吉斯斯坦",
        "KZ" => "哈萨克斯坦",
        "TH" => "泰国",
        "BY" => "白俄罗斯",
        "MD" => "摩尔多瓦",
        "RS" => "塞尔维亚",
        "VA" => "梵蒂冈",
        "BN" => "文莱",
        "SA" => "沙特阿拉伯",
        "IQ" => "伊拉克",
        "SY" => "叙利亚",
        "JO" => "约旦",
        "PS" => "巴勒斯坦",
        "KW" => "科威特",
        "QA" => "卡塔尔",
        "OM" => "阿曼",
        "BH" => "巴林",
        "YE" => "也门",
        "CY" => "塞浦路斯",
        "" => "未知国家",
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u32, code: &str, language: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "name": "Radio", "root": "Genre", "path": ["Jazz"], "matched": true,
            "url": "https://example.test/radio", "stationuuid": uuid::Uuid::from_u128(id as u128).to_string(),
            "countrycode": code, "language": language})
    }

    #[test]
    fn region_and_language_policy_applies_before_deduplication() {
        let rows = vec![
            row(1, "ZA", "english"),
            row(2, "NG", "english"),
            row(3, "IL", "hebrew"),
            row(4, "TR", "turkish"),
            row(5, "US", "English,Arabic"),
            row(6, "FR", "français;ar-SA"),
            row(7, "GB", "العربية"),
            row(8, "US", "english"),
            row(9, "JP", "japanese"),
        ];
        let (records, report) = parse_export(&serde_json::to_string(&rows).unwrap(), "{}").unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(report.excluded_region, 4);
        assert_eq!(report.excluded_arabic, 3);
        assert!(is_arabic("eng,ara"));
        assert!(!is_arabic("guarani"));
    }

    #[test]
    fn chinese_ids_and_multiple_memberships_survive_uuid_deduplication() {
        let mut first = row(45, "CN", "chinese");
        first["root"] = "China".into();
        first["path"] = serde_json::json!(["Shanghai"]);
        let mut second = first.clone();
        second["root"] = "Recommended".into();
        second["path"] = serde_json::json!([]);
        let labels = r#"{"45":{"name":"上海交通广播 FM105.7","entries":[]}}"#;
        let (records, report) = parse_export(
            &serde_json::to_string(&vec![first, second]).unwrap(),
            labels,
        )
        .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(report.duplicates, 1);
        assert_eq!(records[0].station.name, "上海交通广播 FM105.7");
        assert_eq!(records[0].station.province, "上海");
        assert!(records[0]
            .curated
            .iter()
            .any(|e| e.category == Cat::Recommended));
        assert!(records[0]
            .curated
            .iter()
            .any(|e| e.category == Cat::Domestic && e.group == "上海"));
    }

    #[test]
    fn unmatched_invalid_and_cross_country_matches_are_not_playable_rows() {
        let mut conflict = row(1, "DE", "german");
        conflict["root"] = "China".into();
        conflict["path"] = serde_json::json!(["Shanghai"]);
        let mut missing = row(2, "US", "english");
        missing["matched"] = false.into();
        missing["url"] = serde_json::Value::Null;
        let mut invalid = row(3, "US", "english");
        invalid["url"] = "file:///radio.mp3".into();
        let (records, report) = parse_export(
            &serde_json::to_string(&vec![conflict, missing, invalid]).unwrap(),
            "{}",
        )
        .unwrap();
        assert!(records.is_empty());
        assert_eq!(report.unmatched, 1);
        assert_eq!(report.rejected.len(), 2);
    }

    #[test]
    fn full_export_retains_backup_urls_stable_ids_and_authoritative_chinese_names() {
        let json = r#"[{"id":1,"name":"中国之声","root":"国内电台 / 推荐电台","path":"央广","primary_url":"https://apppc.cnr.cn/national?cf=zgzs","urls":["https://apppc.cnr.cn/national?cf=zgzs","https://example.test/live.m3u8","mms://example.test/legacy","https://example.test/backup.mp3"]}]"#;
        let (records, report) = parse_export(json, "{}").unwrap();
        assert_eq!(records.len(), 1);
        let station = &records[0].station;
        assert_eq!(station.uuid, "cradio:1");
        assert_eq!(station.name, "中国之声");
        assert_eq!(station.url, "https://example.test/live.m3u8");
        assert_eq!(station.alternate_urls.len(), 2);
        assert_eq!(report.unsupported_urls, 1);
        assert!(records[0]
            .curated
            .iter()
            .any(|e| e.category == Cat::Recommended));
        let changed = json
            .replace("中国之声", "新台名")
            .replace("live.m3u8", "updated.m3u8");
        assert_eq!(
            parse_export(&changed, "{}").unwrap().0[0].station.uuid,
            station.uuid
        );
    }

    #[test]
    fn full_export_filters_source_geography_and_optional_language_metadata() {
        let json = r#"[
          {"id":1,"name":"South Africa station","root":"国外电台","path":"South Africa","urls":["https://example.test/1"]},
          {"id":2,"name":"Arabic service","root":"国外电台","path":"美国","urls":["https://example.test/2"],"language":"english,ar"},
          {"id":3,"name":"","root":"","path":"","urls":["https://example.test/3"]},
          {"id":4,"name":"法国电台","root":"国外电台","path":"法国","urls":["https://example.test/4"]}
        ]"#;
        let labels = r#"{"3":{"name":"Iran station","paths":[["Multi-national","Iran",0]]}}"#;
        let (records, report) = parse_export(json, labels).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].station.country_code, "FR");
        assert_eq!(report.excluded_region, 2);
        assert_eq!(report.excluded_arabic, 1);
    }

    #[test]
    fn full_export_classification_updates_override_fallback_labels() {
        let labels = r#"{"1":{"name":"旧台名","countrycode":"ZA","entries":[
            {"category":"Recommended","group":""},
            {"category":"Foreign","group":"南非"},
            {"category":"Genres","group":"爵士"}
        ]}}"#;
        let mut row = serde_json::json!({"id":1,"name":"新台名","root":"国内电台",
            "path":"北京","urls":["https://example.test/live"]});
        let parse = |row: &serde_json::Value| {
            parse_export(&serde_json::to_string(&vec![row]).unwrap(), labels)
                .unwrap()
                .0
        };
        let records = parse(&row);
        assert_eq!(records[0].station.country_code, "CN");
        assert!(records[0]
            .curated
            .iter()
            .any(|e| e.category == Cat::Domestic && e.group == "北京"));
        assert!(!records[0]
            .curated
            .iter()
            .any(|e| e.category == Cat::Foreign));
        // Dimensions absent from root/path can still use the offline label supplement.
        assert!(records[0].curated.iter().any(|e| e.category == Cat::Genres));
        row["entries"] = serde_json::json!([{"category":"Domestic","group":"上海"}]);
        let records = parse(&row);
        assert_eq!(records[0].curated.len(), 1);
        assert_eq!(records[0].curated[0].group, "上海");
        row["countrycode"] = "CN".into();
        row["entries"] = serde_json::json!([]);
        assert!(parse(&row)[0].curated.is_empty());
    }

    #[test]
    fn catalog_does_not_ship_session_routes_or_strip_their_parameters() {
        let json = r#"[
        {"id":1,"name":"mixed","primary_url":"https://example.test/live?wsSession=example","urls":["https://example.test/stable"]},
        {"id":2,"name":"temporary","urls":["https://example.test/live?WSIPSERCERT=example"]},
        {"id":3,"name":"ordinary","urls":["https://example.test/live?channel=wssession"]}
    ]"#;
        let (records, report) = parse_export(json, "{}").unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].station.url, "https://example.test/stable");
        assert!(records[0].station.alternate_urls.is_empty());
        assert_eq!(records[1].station.uuid, "cradio:3");
        assert_eq!(report.rejected[0].0, 2);
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("example.test"));
    }
}
