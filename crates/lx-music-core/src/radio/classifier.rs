//! Chinese province inference and 26-category genre classifier ported from Shortwave.

use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::{BTreeSet, HashMap};

pub const CLASSIFIER_VERSION: &str = "curated-zh-v3";

const DIRECT_PROVINCES: &[&str] = &[
    "北京",
    "上海",
    "天津",
    "重庆",
    "河北",
    "山西",
    "内蒙古",
    "辽宁",
    "吉林",
    "黑龙江",
    "江苏",
    "浙江",
    "安徽",
    "福建",
    "江西",
    "山东",
    "河南",
    "湖北",
    "湖南",
    "广东",
    "广西",
    "海南",
    "四川",
    "贵州",
    "云南",
    "西藏",
    "陕西",
    "甘肃",
    "青海",
    "宁夏",
    "新疆",
    "香港",
    "澳门",
    "台湾",
];

/// Longer names come first so substring matching prefers e.g. "内蒙古" / "黑龙江".
const CN_CONTAINS: &[&str] = &[
    "内蒙古",
    "黑龙江",
    "北京",
    "上海",
    "天津",
    "重庆",
    "河北",
    "山西",
    "辽宁",
    "吉林",
    "江苏",
    "浙江",
    "安徽",
    "福建",
    "江西",
    "山东",
    "河南",
    "湖北",
    "湖南",
    "广东",
    "广西",
    "海南",
    "四川",
    "贵州",
    "云南",
    "西藏",
    "陕西",
    "甘肃",
    "青海",
    "宁夏",
    "新疆",
    "香港",
    "澳门",
    "台湾",
];

const PROVINCE_MAP: &[(&str, &str)] = &[
    ("beijing", "北京"),
    ("beijing shi", "北京"),
    ("beijing municipality", "北京"),
    ("peking", "北京"),
    ("shanghai", "上海"),
    ("shanghai shi", "上海"),
    ("shanghai direct administered municipality", "上海"),
    ("tianjin", "天津"),
    ("tianjin shi", "天津"),
    ("tientsin", "天津"),
    ("chongqing", "重庆"),
    ("chongqing shi", "重庆"),
    ("chungking", "重庆"),
    ("hebei", "河北"),
    ("hebei sheng", "河北"),
    ("hopei", "河北"),
    ("hopeh", "河北"),
    ("shanxi", "山西"),
    ("shanxi sheng", "山西"),
    ("shansi", "山西"),
    ("nei mongol", "内蒙古"),
    ("inner mongolia", "内蒙古"),
    ("neimenggu", "内蒙古"),
    ("mongolia", "内蒙古"),
    ("liaoning", "辽宁"),
    ("liaoning sheng", "辽宁"),
    ("dalian", "辽宁"),
    ("jilin", "吉林"),
    ("jilin sheng", "吉林"),
    ("kirin", "吉林"),
    ("heilongjiang", "黑龙江"),
    ("heilongjiang sheng", "黑龙江"),
    ("heilungkiang", "黑龙江"),
    ("amur river", "黑龙江"),
    ("amur", "黑龙江"),
    ("jiangsu", "江苏"),
    ("jiangsu sheng", "江苏"),
    ("kiangsu", "江苏"),
    ("zhejiang", "浙江"),
    ("zhejiang sheng", "浙江"),
    ("chekiang", "浙江"),
    ("anhui", "安徽"),
    ("anhui sheng", "安徽"),
    ("anhwei", "安徽"),
    ("fujian", "福建"),
    ("fujian sheng", "福建"),
    ("fukien", "福建"),
    ("jiangxi", "江西"),
    ("jiangxi sheng", "江西"),
    ("kiangsi", "江西"),
    ("shandong", "山东"),
    ("shandong sheng", "山东"),
    ("shantung", "山东"),
    ("henan", "河南"),
    ("henan sheng", "河南"),
    ("honan", "河南"),
    ("hubei", "湖北"),
    ("hubei sheng", "湖北"),
    ("hupei", "湖北"),
    ("hupeh", "湖北"),
    ("hunan", "湖南"),
    ("hunan sheng", "湖南"),
    ("guangdong", "广东"),
    ("guangdong sheng", "广东"),
    ("kwangtung", "广东"),
    ("guangxi", "广西"),
    ("guangxi zhuangzu zizhiqu", "广西"),
    ("kwangsi", "广西"),
    ("hainan", "海南"),
    ("hainan sheng", "海南"),
    ("sichuan", "四川"),
    ("sichuan sheng", "四川"),
    ("szechuan", "四川"),
    ("szechwan", "四川"),
    ("chengdu", "四川"),
    ("guizhou", "贵州"),
    ("guizhou sheng", "贵州"),
    ("kweichow", "贵州"),
    ("yunnan", "云南"),
    ("yunnan sheng", "云南"),
    ("xizang", "西藏"),
    ("tibet", "西藏"),
    ("shaanxi", "陕西"),
    ("shaanxi sheng", "陕西"),
    ("shensi", "陕西"),
    ("gansu", "甘肃"),
    ("gansu sheng", "甘肃"),
    ("kansu", "甘肃"),
    ("qinghai", "青海"),
    ("qinghai sheng", "青海"),
    ("ningxia", "宁夏"),
    ("ningxia huizu zizhiqu", "宁夏"),
    ("ningsia", "宁夏"),
    ("xinjiang", "新疆"),
    ("xinjiang uygur zizhiqu", "新疆"),
    ("sinkiang", "新疆"),
    ("hong kong", "香港"),
    ("hong kong sar", "香港"),
    ("xianggang", "香港"),
    ("macao", "澳门"),
    ("macau", "澳门"),
    ("aomen", "澳门"),
    ("taiwan", "台湾"),
    ("taiwan hongkong", "台湾"),
];

const CITY_TO_PROVINCE: &[(&str, &str)] = &[
    // 四川
    ("成都", "四川"),
    ("绵阳", "四川"),
    ("德阳", "四川"),
    ("南充", "四川"),
    ("宜宾", "四川"),
    ("泸州", "四川"),
    ("内江", "四川"),
    ("乐山", "四川"),
    ("自贡", "四川"),
    ("攀枝花", "四川"),
    ("达州", "四川"),
    ("广安", "四川"),
    ("遂宁", "四川"),
    ("眉山", "四川"),
    ("资阳", "四川"),
    ("广元", "四川"),
    ("雅安", "四川"),
    ("巴中", "四川"),
    ("凉山", "四川"),
    ("西昌", "四川"),
    ("阿坝", "四川"),
    ("甘孜", "四川"),
    ("邛崃", "四川"),
    ("简阳", "四川"),
    ("都江堰", "四川"),
    ("安岳", "四川"),
    ("中江", "四川"),
    ("三台", "四川"),
    ("仁寿", "四川"),
    ("什邡", "四川"),
    ("郫都", "四川"),
    ("chengdu", "四川"),
    ("chengtu", "四川"),
    ("mianyang", "四川"),
    // 重庆
    ("万州", "重庆"),
    ("涪陵", "重庆"),
    ("黔江", "重庆"),
    ("万盛", "重庆"),
    // 云南
    ("昆明", "云南"),
    ("大理", "云南"),
    ("丽江", "云南"),
    ("曲靖", "云南"),
    ("玉溪", "云南"),
    ("红河", "云南"),
    ("保山", "云南"),
    ("昭通", "云南"),
    ("普洱", "云南"),
    ("西双版纳", "云南"),
    ("kunming", "云南"),
    // 贵州
    ("贵阳", "贵州"),
    ("遵义", "贵州"),
    ("六盘水", "贵州"),
    ("毕节", "贵州"),
    ("安顺", "贵州"),
    ("guiyang", "贵州"),
    // 广东
    ("广州", "广东"),
    ("深圳", "广东"),
    ("东莞", "广东"),
    ("佛山", "广东"),
    ("珠海", "广东"),
    ("中山", "广东"),
    ("惠州", "广东"),
    ("汕头", "广东"),
    ("湛江", "广东"),
    ("茂名", "广东"),
    ("江门", "广东"),
    ("肇庆", "广东"),
    ("韶关", "广东"),
    ("梅州", "广东"),
    ("揭阳", "广东"),
    ("云浮", "广东"),
    ("化州", "广东"),
    ("guangzhou", "广东"),
    ("shenzhen", "广东"),
    // 广西
    ("南宁", "广西"),
    ("桂林", "广西"),
    ("柳州", "广西"),
    ("北海", "广西"),
    ("玉林", "广西"),
    ("nanning", "广西"),
    // 海南
    ("海口", "海南"),
    ("三亚", "海南"),
    ("haikou", "海南"),
    ("sanya", "海南"),
    // 湖南
    ("长沙", "湖南"),
    ("株洲", "湖南"),
    ("湘潭", "湖南"),
    ("衡阳", "湖南"),
    ("岳阳", "湖南"),
    ("常德", "湖南"),
    ("张家界", "湖南"),
    ("changsha", "湖南"),
    // 湖北
    ("武汉", "湖北"),
    ("宜昌", "湖北"),
    ("襄阳", "湖北"),
    ("十堰", "湖北"),
    ("荆州", "湖北"),
    ("黄冈", "湖北"),
    ("黄石", "湖北"),
    ("wuhan", "湖北"),
    // 河南
    ("郑州", "河南"),
    ("洛阳", "河南"),
    ("开封", "河南"),
    ("南阳", "河南"),
    ("新乡", "河南"),
    ("安阳", "河南"),
    ("许昌", "河南"),
    ("信阳", "河南"),
    ("驻马店", "河南"),
    ("三门峡", "河南"),
    ("偃师", "河南"),
    ("zhengzhou", "河南"),
    // 河北
    ("石家庄", "河北"),
    ("唐山", "河北"),
    ("保定", "河北"),
    ("邯郸", "河北"),
    ("廊坊", "河北"),
    ("沧州", "河北"),
    ("张家口", "河北"),
    ("承德", "河北"),
    ("秦皇岛", "河北"),
    ("宣化", "河北"),
    ("浑源", "河北"),
    ("shijiazhuang", "河北"),
    // 山东
    ("济南", "山东"),
    ("青岛", "山东"),
    ("烟台", "山东"),
    ("潍坊", "山东"),
    ("临沂", "山东"),
    ("淄博", "山东"),
    ("济宁", "山东"),
    ("威海", "山东"),
    ("东营", "山东"),
    ("泰安", "山东"),
    ("日照", "山东"),
    ("德州", "山东"),
    ("聊城", "山东"),
    ("滨州", "山东"),
    ("菏泽", "山东"),
    ("利津", "山东"),
    ("jinan", "山东"),
    ("qingdao", "山东"),
    // 山西
    ("太原", "山西"),
    ("大同", "山西"),
    ("运城", "山西"),
    ("临汾", "山西"),
    ("长治", "山西"),
    ("晋中", "山西"),
    ("taiyuan", "山西"),
    // 陕西
    ("西安", "陕西"),
    ("咸阳", "陕西"),
    ("宝鸡", "陕西"),
    ("渭南", "陕西"),
    ("延安", "陕西"),
    ("榆林", "陕西"),
    ("汉中", "陕西"),
    ("xian", "陕西"),
    ("xi'an", "陕西"),
    // 甘肃
    ("兰州", "甘肃"),
    ("天水", "甘肃"),
    ("酒泉", "甘肃"),
    ("张掖", "甘肃"),
    ("lanzhou", "甘肃"),
    // 青海
    ("西宁", "青海"),
    ("xining", "青海"),
    // 宁夏
    ("银川", "宁夏"),
    ("yinchuan", "宁夏"),
    // 新疆
    ("乌鲁木齐", "新疆"),
    ("喀什", "新疆"),
    ("伊犁", "新疆"),
    ("昌吉", "新疆"),
    ("哈密", "新疆"),
    ("urumqi", "新疆"),
    ("urumchi", "新疆"),
    // 西藏
    ("拉萨", "西藏"),
    ("lhasa", "西藏"),
    // 内蒙古
    ("呼和浩特", "内蒙古"),
    ("包头", "内蒙古"),
    ("赤峰", "内蒙古"),
    ("鄂尔多斯", "内蒙古"),
    ("呼伦贝尔", "内蒙古"),
    ("乌海", "内蒙古"),
    ("huhhot", "内蒙古"),
    ("hohhot", "内蒙古"),
    // 辽宁
    ("沈阳", "辽宁"),
    ("大连", "辽宁"),
    ("鞍山", "辽宁"),
    ("抚顺", "辽宁"),
    ("本溪", "辽宁"),
    ("丹东", "辽宁"),
    ("锦州", "辽宁"),
    ("营口", "辽宁"),
    ("辽阳", "辽宁"),
    ("盘锦", "辽宁"),
    ("shenyang", "辽宁"),
    ("dalian", "辽宁"),
    // 吉林
    ("长春", "吉林"),
    ("吉林市", "吉林"),
    ("延边", "吉林"),
    ("四平", "吉林"),
    ("通化", "吉林"),
    ("changchun", "吉林"),
    // 黑龙江
    ("哈尔滨", "黑龙江"),
    ("齐齐哈尔", "黑龙江"),
    ("大庆", "黑龙江"),
    ("牡丹江", "黑龙江"),
    ("佳木斯", "黑龙江"),
    ("伊春", "黑龙江"),
    ("haerbin", "黑龙江"),
    ("harbin", "黑龙江"),
    // 江苏
    ("南京", "江苏"),
    ("苏州", "江苏"),
    ("无锡", "江苏"),
    ("常州", "江苏"),
    ("南通", "江苏"),
    ("扬州", "江苏"),
    ("徐州", "江苏"),
    ("盐城", "江苏"),
    ("泰州", "江苏"),
    ("镇江", "江苏"),
    ("淮安", "江苏"),
    ("连云港", "江苏"),
    ("宿迁", "江苏"),
    ("nanjing", "江苏"),
    ("suzhou", "江苏"),
    // 浙江
    ("杭州", "浙江"),
    ("宁波", "浙江"),
    ("温州", "浙江"),
    ("嘉兴", "浙江"),
    ("绍兴", "浙江"),
    ("金华", "浙江"),
    ("台州", "浙江"),
    ("湖州", "浙江"),
    ("衢州", "浙江"),
    ("丽水", "浙江"),
    ("舟山", "浙江"),
    ("义乌", "浙江"),
    ("hangzhou", "浙江"),
    ("ningbo", "浙江"),
    // 安徽
    ("合肥", "安徽"),
    ("芜湖", "安徽"),
    ("蚌埠", "安徽"),
    ("阜阳", "安徽"),
    ("安庆", "安徽"),
    ("亳州", "安徽"),
    ("黄山", "安徽"),
    ("hefei", "安徽"),
    // 福建
    ("福州", "福建"),
    ("厦门", "福建"),
    ("泉州", "福建"),
    ("漳州", "福建"),
    ("莆田", "福建"),
    ("三明", "福建"),
    ("南平", "福建"),
    ("龙岩", "福建"),
    ("宁德", "福建"),
    ("永安", "福建"),
    ("fuzhou", "福建"),
    ("xiamen", "福建"),
    // 江西
    ("南昌", "江西"),
    ("赣州", "江西"),
    ("九江", "江西"),
    ("上饶", "江西"),
    ("宜春", "江西"),
    ("nanchang", "江西"),
    // 城区词
    ("浦东", "上海"),
    ("徐汇", "上海"),
    ("闵行", "上海"),
    ("虹口", "上海"),
    ("海淀", "北京"),
    ("朝阳", "北京"),
    ("丰台", "北京"),
    ("通州", "北京"),
    ("昌平", "北京"),
    ("滨海", "天津"),
];

pub const GENRE_CATEGORIES: &[(&str, &[&str])] = &[
    (
        "新闻资讯",
        &[
            "news",
            "news radio",
            "breaking news",
            "current affairs",
            "current affairs radio",
            "information",
            "info",
            "public news",
            "all news",
            "talk news",
            "npr",
            "新闻",
            "资讯",
            "时政",
            "时事",
        ],
    ),
    (
        "谈话广播",
        &[
            "talk",
            "talk radio",
            "talk show",
            "interview",
            "discussion",
            "spoken",
            "spoken word",
            "call-in",
            "call in",
            "conversation",
            "谈话",
            "访谈",
            "脱口秀",
        ],
    ),
    (
        "体育赛事",
        &[
            "sport",
            "sports",
            "football",
            "soccer",
            "basketball",
            "baseball",
            "hockey",
            "tennis",
            "formula 1",
            "f1",
            "racing",
            "体育",
            "赛事",
            "足球",
            "篮球",
        ],
    ),
    (
        "华语音乐",
        &[
            "chinese",
            "c-pop",
            "cpop",
            "mandopop",
            "cantopop",
            "mandarin",
            "cantonese",
            "chinese pop",
            "chinese music",
            "hokkien",
            "taiwanese",
            "华语",
            "国语",
            "粤语",
            "中文歌",
            "华语流行",
        ],
    ),
    (
        "流行金曲",
        &[
            "pop",
            "pop music",
            "top 40",
            "top40",
            "charts",
            "hits",
            "hit music",
            "adult contemporary",
            "hot ac",
            "contemporary",
            "mainstream",
            "流行",
            "金曲",
        ],
    ),
    (
        "摇滚",
        &[
            "rock",
            "classic rock",
            "alternative rock",
            "indie rock",
            "hard rock",
            "soft rock",
            "progressive rock",
            "rock and roll",
            "rock n roll",
            "rock'n'roll",
            "grunge",
            "psychedelic",
            "garage rock",
            "摇滚",
        ],
    ),
    (
        "爵士",
        &[
            "jazz",
            "smooth jazz",
            "bebop",
            "swing",
            "jazz fusion",
            "big band",
            "vocal jazz",
            "acid jazz",
            "爵士",
        ],
    ),
    (
        "古典音乐",
        &[
            "classical",
            "classical music",
            "opera",
            "symphony",
            "baroque",
            "chamber music",
            "orchestra",
            "piano classical",
            "古典",
            "歌剧",
            "交响",
        ],
    ),
    (
        "电子音乐",
        &[
            "electronic",
            "electronica",
            "edm",
            "house",
            "techno",
            "trance",
            "dubstep",
            "drum and bass",
            "dnb",
            "drum & bass",
            "synthwave",
            "electro",
            "idm",
            "ambient electronic",
            "电子",
        ],
    ),
    (
        "舞曲迪斯科",
        &[
            "dance",
            "dance music",
            "disco",
            "club",
            "eurodance",
            "italo disco",
            "dance pop",
            "edm dance",
            "舞曲",
            "迪斯科",
        ],
    ),
    (
        "嘻哈说唱",
        &[
            "hip hop", "hip-hop", "hiphop", "rap", "trap", "grime", "boom bap", "说唱", "嘻哈",
        ],
    ),
    (
        "R&B灵魂",
        &[
            "r&b",
            "rnb",
            "rhythm and blues",
            "soul",
            "neo soul",
            "motown",
            "funk",
            "gospel r&b",
            "灵魂",
        ],
    ),
    (
        "乡村民谣",
        &[
            "country",
            "folk",
            "folk music",
            "bluegrass",
            "americana",
            "singer songwriter",
            "singer-songwriter",
            "acoustic",
            "民谣",
            "乡村",
        ],
    ),
    (
        "蓝调",
        &[
            "blues",
            "delta blues",
            "blues rock",
            "electric blues",
            "蓝调",
        ],
    ),
    (
        "金属",
        &[
            "metal",
            "heavy metal",
            "death metal",
            "black metal",
            "power metal",
            "metalcore",
            "thrash",
            "doom metal",
            "nu metal",
            "金属",
        ],
    ),
    (
        "朋克另类",
        &[
            "punk",
            "punk rock",
            "post punk",
            "post-punk",
            "new wave",
            "alternative",
            "indie",
            "indie pop",
            "emo",
            "ska punk",
            "朋克",
            "另类",
        ],
    ),
    (
        "雷鬼加勒比",
        &[
            "reggae",
            "dancehall",
            "ska",
            "dub",
            "soca",
            "calypso",
            "reggaeton",
            "雷鬼",
        ],
    ),
    (
        "拉丁音乐",
        &[
            "latin",
            "latin music",
            "salsa",
            "bachata",
            "cumbia",
            "tango",
            "merengue",
            "bossa nova",
            "samba",
            "latin pop",
            "拉丁",
        ],
    ),
    (
        "世界民族",
        &[
            "world",
            "world music",
            "ethnic",
            "african",
            "arabic",
            "bollywood",
            "flamenco",
            "fado",
            "klezmer",
            "celtic",
            "indian",
            "middle eastern",
            "民族",
            "世界音乐",
        ],
    ),
    (
        "日韩潮流",
        &[
            "j-pop",
            "jpop",
            "k-pop",
            "kpop",
            "japanese music",
            "korean music",
            "anime song",
            "jrock",
            "j-rock",
            "日语",
            "韩语",
            "日韩",
        ],
    ),
    (
        "怀旧金曲",
        &[
            "oldies",
            "retro",
            "golden oldies",
            "50s",
            "60s",
            "70s",
            "80s",
            "90s",
            "2000s",
            "2010s",
            "1950s",
            "1960s",
            "1970s",
            "1980s",
            "1990s",
            "classic hits",
            "gold",
            "怀旧",
            "经典老歌",
        ],
    ),
    (
        "影视动漫",
        &[
            "soundtrack",
            "film music",
            "movie music",
            "musical",
            "anime",
            "game music",
            "video game music",
            "ost",
            "score",
            "影视",
            "动漫",
            "原声",
        ],
    ),
    (
        "轻音乐放松",
        &[
            "easy listening",
            "lounge",
            "chillout",
            "chill out",
            "chill",
            "relax",
            "relaxing",
            "ambient",
            "meditation",
            "new age",
            "instrumental",
            "piano",
            "sleep",
            "spa",
            "轻音乐",
            "放松",
            "冥想",
        ],
    ),
    (
        "宗教福音",
        &[
            "gospel",
            "christian",
            "worship",
            "religious",
            "spiritual",
            "church music",
            "catholic",
            "islamic",
            "quran",
            "buddhism",
            "宗教",
            "福音",
            "赞美诗",
        ],
    ),
    (
        "儿童教育",
        &[
            "kids",
            "children",
            "childrens",
            "education",
            "educational",
            "learning",
            "storytelling",
            "nursery",
            "儿童",
            "少儿",
            "教育",
        ],
    ),
    (
        "公共社区",
        &[
            "public radio",
            "community",
            "community radio",
            "college",
            "campus",
            "university",
            "local radio",
            "public",
            "non-commercial",
            "社区",
            "公共",
        ],
    ),
];

struct ClassifierIndex {
    province_map: HashMap<&'static str, &'static str>,
    province_eng_keys: Vec<(&'static str, &'static str)>,
    city_keys: Vec<(&'static str, &'static str)>,
    exact_alias: HashMap<String, usize>,
    contain_aliases: Vec<(String, usize)>,
}

static DECADE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:19|20)?(50|60|70|80|90|00|10)(?:'s|s|er)?$").unwrap());
static SPLIT_TAGS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[,;|/]+").unwrap());

static INDEX: Lazy<ClassifierIndex> = Lazy::new(|| {
    let mut province_map = HashMap::new();
    for &(k, v) in PROVINCE_MAP {
        province_map.insert(k, v);
    }
    let mut province_eng_keys: Vec<(&'static str, &'static str)> = PROVINCE_MAP.to_vec();
    province_eng_keys.sort_by_key(|key| std::cmp::Reverse(key.0.len()));

    let mut city_keys: Vec<(&'static str, &'static str)> = CITY_TO_PROVINCE.to_vec();
    city_keys.sort_by_key(|key| std::cmp::Reverse(key.0.chars().count()));

    let mut exact_alias = HashMap::new();
    let mut contain_aliases = Vec::new();
    for (cat_idx, &(_cat, aliases)) in GENRE_CATEGORIES.iter().enumerate() {
        for &alias in aliases {
            let key = normalise_tag(alias);
            if key.is_empty() {
                continue;
            }
            exact_alias.entry(key.clone()).or_insert(cat_idx);
            if key.contains(' ') || key.contains('-') || key.contains('&') {
                contain_aliases.push((key, cat_idx));
            }
        }
    }
    contain_aliases.sort_by_key(|alias| std::cmp::Reverse(alias.0.len()));

    ClassifierIndex {
        province_map,
        province_eng_keys,
        city_keys,
        exact_alias,
        contain_aliases,
    }
});

fn normalise_tag(raw: &str) -> String {
    let text = raw
        .trim()
        .to_lowercase()
        .replace('＆', "&")
        .replace(['’', '´'], "'");
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(caps) = DECADE_RE.captures(&compact) {
        let d = &caps[1];
        return match d {
            "00" => "2000s".into(),
            "10" => "2010s".into(),
            _ => format!("19{d}s"),
        };
    }
    let mut cleaned = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        let mapped = match ch {
            '_' | '.' => ' ',
            c if c.is_alphanumeric() || matches!(c, '&' | '+' | '-' | '\'') => c,
            _ => ' ',
        };
        if mapped == ' ' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(mapped);
            prev_space = false;
        }
    }
    cleaned.trim().to_string()
}

fn norm_province(state: &str) -> Option<&'static str> {
    let text = state.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(&p) = DIRECT_PROVINCES.iter().find(|&&p| p == text) {
        return Some(p);
    }
    let lower = text.to_lowercase();
    if let Some(&p) = INDEX.province_map.get(lower.as_str()) {
        return Some(p);
    }
    for &cn in CN_CONTAINS {
        if text.contains(cn) {
            return Some(cn);
        }
    }
    for &(eng, cn) in &INDEX.province_eng_keys {
        if lower.contains(eng) || eng.contains(lower.as_str()) {
            return Some(cn);
        }
    }
    for &(city, cn) in &INDEX.city_keys {
        if city.is_ascii() {
            if lower.contains(city) {
                return Some(cn);
            }
        } else if text.contains(city) {
            return Some(cn);
        }
    }
    None
}

fn infer_province_from_text(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    for &cn in CN_CONTAINS {
        if text.contains(cn) {
            return Some(cn);
        }
    }
    let lower = text.to_lowercase();
    for &(eng, cn) in &INDEX.province_eng_keys {
        if eng.len() >= 4 && lower.contains(eng) {
            return Some(cn);
        }
    }
    for &(city, cn) in &INDEX.city_keys {
        if city.is_ascii() {
            if lower.contains(city) {
                return Some(cn);
            }
        } else if text.contains(city) {
            return Some(cn);
        }
    }
    None
}

pub fn resolve_domestic_province(state: &str, name: &str, tags: &str) -> &'static str {
    norm_province(state)
        .or_else(|| infer_province_from_text(name))
        .or_else(|| infer_province_from_text(tags))
        .unwrap_or("其他")
}

pub fn is_domestic_station(country_code: &str, country: &str) -> bool {
    if country_code.trim().eq_ignore_ascii_case("CN") {
        return true;
    }
    let c = country.trim().to_lowercase();
    matches!(c.as_str(), "china" | "中国" | "cn")
}

pub fn classify_genres(tags_raw: &str) -> Vec<&'static str> {
    let mut found = BTreeSet::new();
    for part in SPLIT_TAGS_RE.split(tags_raw) {
        let tag = normalise_tag(part);
        if tag.is_empty() {
            continue;
        }
        if let Some(&cat_idx) = INDEX.exact_alias.get(&tag) {
            found.insert(cat_idx);
            continue;
        }
        let padded = format!(" {tag} ");
        for (alias, cat_idx) in &INDEX.contain_aliases {
            let needle = format!(" {alias} ");
            if padded.contains(&needle) {
                found.insert(*cat_idx);
            }
        }
    }
    found
        .into_iter()
        .map(|idx| GENRE_CATEGORIES[idx].0)
        .collect()
}

pub fn genre_rank(name: &str) -> usize {
    GENRE_CATEGORIES
        .iter()
        .position(|&(cat, _)| cat == name)
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_domestic_provinces_across_state_name_and_city() {
        assert_eq!(resolve_domestic_province("Sichuan", "Test FM", ""), "四川");
        assert_eq!(
            resolve_domestic_province("", "绵阳交通广播 FM90.6", ""),
            "四川"
        );
        assert_eq!(resolve_domestic_province("", "浦东之声", ""), "上海");
        assert_eq!(
            resolve_domestic_province("", "未知电台", "hangzhou,pop"),
            "浙江"
        );
        assert_eq!(resolve_domestic_province("", "中央广播", "news"), "其他");
    }

    #[test]
    fn classifies_genres_without_short_substring_false_positives() {
        assert_eq!(
            classify_genres("80s, classic rock, talk"),
            vec!["谈话广播", "摇滚", "怀旧金曲"]
        );
        // "popular" must not match "pop", "trap" matches hip-hop not rap substring
        assert_eq!(classify_genres("popular"), Vec::<&str>::new());
        assert_eq!(classify_genres("trap, c-pop"), vec!["华语音乐", "嘻哈说唱"]);
    }
}
