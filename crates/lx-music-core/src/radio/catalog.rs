use super::classifier::{
    classify_genres, genre_rank, is_domestic_station, resolve_domestic_province,
};
use super::models::{RadioCatalogEntry, RadioCategory, RadioStation};

pub const CATALOG_VERSION: &str = "cradio-layout-v1";

pub const COMPREHENSIVE_GROUPS: &[&str] = &[
    "音乐娱乐",
    "新闻综合",
    "财经经济",
    "评书相声",
    "曲艺戏曲",
    "文体教育",
    "交通城市",
    "国家电台",
    "地方电台",
    "港澳电台",
    "台湾电台",
    "外语学习",
    "外语音乐",
    "国外电台",
];

pub const DOMESTIC_GROUPS: &[&str] = &[
    "国广",
    "央广",
    "央视",
    "港澳",
    "台湾",
    "安徽",
    "北京",
    "重庆",
    "福建",
    "甘肃",
    "广东",
    "广西",
    "贵州",
    "海南",
    "河北",
    "河南",
    "黑龙江",
    "湖北",
    "湖南",
    "吉林",
    "江苏",
    "江西",
    "辽宁",
    "内蒙古",
    "宁夏",
    "青海",
    "山东",
    "山西",
    "陕西",
    "上海",
    "四川",
    "天津",
    "西藏",
    "新疆",
    "云南",
    "浙江",
    "网络",
    "其他",
];

pub fn fixed_groups(category: RadioCategory) -> &'static [&'static str] {
    match category {
        RadioCategory::Comprehensive => COMPREHENSIVE_GROUPS,
        RadioCategory::Domestic => DOMESTIC_GROUPS,
        _ => &[],
    }
}

pub fn group_rank(category: RadioCategory, name: &str) -> usize {
    if category == RadioCategory::Genres {
        genre_rank(name)
    } else {
        fixed_groups(category)
            .iter()
            .position(|group| *group == name)
            .unwrap_or(usize::MAX)
    }
}

fn has_brand(name: &str, brand: &str) -> bool {
    name.split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| {
            token == brand
                || token.strip_prefix(brand).is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
}

fn broadcaster(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    if has_brand(&lower, "cri") || name.contains("国际广播") || name.contains("国广") {
        Some("国广")
    } else if has_brand(&lower, "cnr") || name.contains("中央人民广播") || name.contains("央广")
    {
        Some("央广")
    } else if has_brand(&lower, "cctv") || name.contains("央视") || name.contains("中央电视")
    {
        Some("央视")
    } else {
        None
    }
}

fn domestic_group(station: &RadioStation) -> Option<String> {
    let code = station.country_code.trim().to_ascii_uppercase();
    let country = station.country.trim().to_lowercase();
    let province = if station.province.is_empty() || station.province == "其他" {
        resolve_domestic_province(&station.state, &station.name, &station.tags)
    } else {
        &station.province
    };
    if matches!(code.as_str(), "HK" | "MO")
        || matches!(
            country.as_str(),
            "hong kong" | "macao" | "macau" | "香港" | "澳门"
        )
    {
        return Some("港澳".into());
    }
    if code == "TW" || matches!(country.as_str(), "taiwan" | "台湾") {
        return Some("台湾".into());
    }
    let domestic = station.is_domestic || is_domestic_station(&code, &country);
    if !domestic {
        return None;
    }
    if let Some(group) = broadcaster(&station.name) {
        return Some(group.into());
    }
    if matches!(province, "香港" | "澳门" | "港澳") {
        return Some("港澳".into());
    }
    if province != "其他" && !province.is_empty() {
        return Some(province.into());
    }
    let tags = station.tags.to_lowercase();
    if station.name.contains("网络") || tags.contains("internet") || tags.contains("网络") {
        Some("网络".into())
    } else {
        Some("其他".into())
    }
}

pub fn inferred_entries(station: &RadioStation) -> Vec<RadioCatalogEntry> {
    let mut entries = Vec::new();
    let mut add = |category, group: &str| {
        if !entries
            .iter()
            .any(|entry: &RadioCatalogEntry| entry.category == category && entry.group == group)
        {
            entries.push(RadioCatalogEntry {
                category,
                group: group.into(),
                position: 0,
            });
        }
    };
    let domestic = domestic_group(station);
    if let Some(group) = domestic.as_deref() {
        add(RadioCategory::Domestic, group);
        let content_group = match group {
            "国广" | "央广" | "央视" => Some("国家电台"),
            "港澳" => Some("港澳电台"),
            "台湾" => Some("台湾电台"),
            "网络" | "其他" => None,
            _ => Some("地方电台"),
        };
        if let Some(content_group) = content_group {
            add(RadioCategory::Comprehensive, content_group);
        }
    } else {
        add(
            RadioCategory::Foreign,
            if station.country.trim().is_empty() {
                "未知国家"
            } else {
                station.country.trim()
            },
        );
        add(RadioCategory::Comprehensive, "国外电台");
    }
    let genres = classify_genres(&station.tags);
    for genre in &genres {
        add(RadioCategory::Genres, genre);
    }
    let text = format!("{} {}", station.name, station.tags).to_lowercase();
    let music = genres.iter().any(|genre| {
        !matches!(
            *genre,
            "新闻资讯" | "谈话广播" | "体育赛事" | "宗教福音" | "儿童教育" | "公共社区"
        )
    }) || ["音乐", "music", "娱乐"]
        .iter()
        .any(|term| text.contains(term));
    if music {
        add(RadioCategory::Comprehensive, "音乐娱乐");
        if domestic.is_none() {
            add(RadioCategory::Comprehensive, "外语音乐");
        }
    }
    for (group, terms) in [
        ("新闻综合", &["新闻", "综合", "news", "talk"][..]),
        (
            "财经经济",
            &["财经", "经济", "证券", "finance", "business", "economy"][..],
        ),
        (
            "评书相声",
            &["评书", "相声", "故事", "storytelling", "crosstalk"][..],
        ),
        (
            "曲艺戏曲",
            &["曲艺", "戏曲", "京剧", "越剧", "豫剧", "chinese opera"][..],
        ),
        (
            "文体教育",
            &["体育", "教育", "文化", "sports", "education"][..],
        ),
        ("交通城市", &["交通", "城市", "都市", "traffic"][..]),
        (
            "外语学习",
            &[
                "外语",
                "英语教学",
                "英语学习",
                "learn english",
                "language learning",
            ][..],
        ),
    ] {
        if terms.iter().any(|term| text.contains(term)) {
            add(RadioCategory::Comprehensive, group);
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups(station: &RadioStation, category: RadioCategory) -> Vec<String> {
        inferred_entries(station)
            .into_iter()
            .filter(|entry| entry.category == category)
            .map(|entry| entry.group)
            .collect()
    }

    #[test]
    fn national_broadcasters_take_precedence_over_province() {
        let station = RadioStation {
            name: "CNR1 中国之声".into(),
            country_code: "CN".into(),
            province: "北京".into(),
            tags: "news".into(),
            ..Default::default()
        };
        assert_eq!(groups(&station, RadioCategory::Domestic), ["央广"]);
        assert_eq!(
            groups(&station, RadioCategory::Comprehensive),
            ["国家电台", "新闻综合"]
        );
        assert!(groups(&station, RadioCategory::Recommended).is_empty());
        assert_eq!(broadcaster("Christmas Radio"), None);
    }

    #[test]
    fn regions_and_multiple_content_groups_are_independent() {
        let station = RadioStation {
            name: "四川交通广播".into(),
            country_code: "CN".into(),
            ..Default::default()
        };
        assert_eq!(groups(&station, RadioCategory::Domestic), ["四川"]);
        assert_eq!(
            groups(&station, RadioCategory::Comprehensive),
            ["地方电台", "交通城市"]
        );
        for (code, expected) in [("HK", "港澳"), ("MO", "港澳"), ("TW", "台湾")] {
            let station = RadioStation {
                country_code: code.into(),
                ..Default::default()
            };
            assert_eq!(groups(&station, RadioCategory::Domestic), [expected]);
            assert!(groups(&station, RadioCategory::Foreign).is_empty());
        }
    }
}
