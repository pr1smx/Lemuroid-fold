use std::collections::HashMap;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Default)]
pub struct NameResolver {
    /// Lowercased relative or filename -> display name from gamelist.xml / game_names.json
    xml_by_path: HashMap<PathBuf, String>,
    xml_by_stem: HashMap<String, String>,
    custom_by_stem: HashMap<String, String>,
}

impl NameResolver {
    pub fn build(roms_root: &Path, system_dir: &Path) -> Self {
        let mut resolver = Self::default();

        // 1. Optional user overrides: runtime/system/game_names.json
        let custom_json = system_dir.join("game_names.json");
        if let Ok(text) = std::fs::read_to_string(&custom_json) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&text) {
                for (k, v) in map {
                    resolver.custom_by_stem.insert(k.to_lowercase(), v);
                }
            }
        }

        // 2. Scan gamelist.xml files inside roms_root (EmuELEC / EmulationStation format)
        if roms_root.exists() {
            for entry in WalkDir::new(roms_root)
                .max_depth(3)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.file_type().is_file() {
                    if let Some(fname) = entry.file_name().to_str() {
                        if fname.eq_ignore_ascii_case("gamelist.xml") {
                            resolver.ingest_gamelist_xml(entry.path());
                        }
                    }
                }
            }
        }

        resolver
    }

    fn ingest_gamelist_xml(&mut self, xml_path: &Path) {
        let Ok(content) = std::fs::read_to_string(xml_path) else {
            return;
        };
        let Some(base_dir) = xml_path.parent() else {
            return;
        };

        for (rel_path, name) in parse_gamelist_xml(&content) {
            let clean = rel_path.trim().trim_start_matches("./").trim_start_matches(".\\");
            if clean.is_empty() || name.is_empty() {
                continue;
            }
            let full = base_dir.join(clean);
            if let Some(stem) = Path::new(clean).file_stem().and_then(|s| s.to_str()) {
                self.xml_by_stem
                    .entry(stem.to_lowercase())
                    .or_insert_with(|| name.clone());
            }
            self.xml_by_path.insert(full, name);
        }
    }

    /// Resolves a human-friendly game title for a ROM path. Returns `None` if no better name than the filename exists.
    pub fn resolve(&self, rom_path: &Path, stem: &str) -> Option<String> {
        let stem_lower = stem.to_lowercase();

        // Priority 1: User custom JSON map
        if let Some(name) = self.custom_by_stem.get(&stem_lower) {
            return Some(name.clone());
        }
        // Priority 2: Exact path match from gamelist.xml
        if let Some(name) = self.xml_by_path.get(rom_path) {
            return Some(name.clone());
        }
        // Priority 3: Stem match from gamelist.xml
        if let Some(name) = self.xml_by_stem.get(&stem_lower) {
            return Some(name.clone());
        }
        // Priority 4: Built-in arcade ROM database (exact + smart version/clone rules)
        if let Some(name) = lookup_builtin_arcade_name(&stem_lower) {
            return Some(name);
        }
        None
    }
}

pub fn parse_gamelist_xml(xml: &str) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<game") {
        rest = &rest[start..];
        let Some(end) = rest.find("</game>") else {
            break;
        };
        let block = &rest[..end];
        rest = &rest[end + 7..];

        if let (Some(p), Some(n)) = (extract_xml_tag(block, "path"), extract_xml_tag(block, "name")) {
            results.push((decode_xml_entities(&p), decode_xml_entities(&n)));
        }
    }
    results
}

fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let s = block.find(&open)? + open.len();
    let e = block[s..].find(&close)?;
    Some(block[s..s + e].trim().to_string())
}

fn decode_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

pub fn lookup_builtin_arcade_name(stem_lower: &str) -> Option<String> {
    // 1. Exact lookup
    for &(key, name) in ARCADE_EXACT_NAMES {
        if key == stem_lower {
            return Some(name.to_string());
        }
    }

    // 2. Smart clone / revision fallback for popular arcade series
    if let Some(rest) = stem_lower.strip_prefix("kov2p") {
        if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
            return Some(format!("三国战纪2 群雄争霸 (V{})", rest));
        }
        return Some(format!("三国战纪2 群雄争霸 [{}]", rest));
    }
    if let Some(rest) = stem_lower.strip_prefix("kov2") {
        if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
            return Some(format!("三国战纪2 (V{})", rest));
        }
        return Some(format!("三国战纪2 改版 [{}]", rest));
    }
    if let Some(rest) = stem_lower.strip_prefix("kovshp") {
        if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
            return Some(format!("三国战纪 风云再起 (V{})", rest));
        }
        return Some(format!("三国战纪 风云再起 改版 [{}]", rest));
    }
    if let Some(rest) = stem_lower.strip_prefix("kovplus") {
        return Some(format!("三国战纪 正宗Plus [{}]", rest));
    }
    if let Some(rest) = stem_lower.strip_prefix("kov") {
        if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
            return Some(format!("三国战纪 (V{})", rest));
        }
    }

    // Try stripping single trailing region/clone suffix (u, j, e, a, b, h, r1, etc.)
    for suffix in ["u", "j", "e", "a", "b", "c", "h", "w", "r1", "r2", "p", "n"] {
        if let Some(base) = stem_lower.strip_suffix(suffix) {
            if base.len() >= 3 {
                for &(key, name) in ARCADE_EXACT_NAMES {
                    if key == base {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }

    None
}

/// Built-in classic arcade ROM ID -> Chinese/English game title dictionary (FBNeo / MAME).
const ARCADE_EXACT_NAMES: &[(&str, &str)] = &[
    // --- PGM / IGS 三国战纪 & 西游释厄传系列 ---
    ("kov", "三国战纪 (Knights of Valour)"),
    ("kov111", "三国战纪 (V111)"),
    ("kov114", "三国战纪 (V114)"),
    ("kov115", "三国战纪 (V115)"),
    ("kovplus", "三国战纪 正宗Plus"),
    ("kovplus2017", "三国战纪 正宗Plus 2017"),
    ("kovplus20tx", "三国战纪 正宗Plus 20周年特效版"),
    ("kovsh", "三国战纪 武将争霸"),
    ("kovshp", "三国战纪 风云再起"),
    ("kovshp100", "三国战纪 风云再起 (V100)"),
    ("kovshp101", "三国战纪 风云再起 (V101)"),
    ("kovshpd3dw", "三国战纪 风云再起 帝王/大帝版"),
    ("kovshpzqhl", "三国战纪 风云再起 最强火力"),
    ("kovshpqszltw", "三国战纪 风云再起 群雄争霸/无双版"),
    ("kovytzy", "三国战纪 一统中原"),
    ("kovytzyws", "三国战纪 一统中原 无双版"),
    ("kovytzyce", "三国战纪 一统中原 加强版"),
    ("kovlsyxqszl", "三国战纪 乱世英雄 群雄逐鹿"),
    ("kovlsyxqxzlp", "三国战纪 乱世英雄 群雄逐鹿Plus"),
    ("kovassgn", "三国战纪 傲世三国"),
    ("kov2", "三国战纪2"),
    ("kov2100", "三国战纪2 (V100)"),
    ("kov2101", "三国战纪2 (V101)"),
    ("kov2102", "三国战纪2 (V102)"),
    ("kov21022", "三国战纪2 (V102-2)"),
    ("kov2103", "三国战纪2 (V103)"),
    ("kov2104", "三国战纪2 (V104)"),
    ("kov2106", "三国战纪2 (V106)"),
    ("kov2dzxx", "三国战纪2 刀战天下/大展雄风"),
    ("kov2p", "三国战纪2 群雄争霸"),
    ("kov2p200", "三国战纪2 群雄争霸 (V200)"),
    ("kov2p202", "三国战纪2 群雄争霸 (V202)"),
    ("kov2p204", "三国战纪2 群雄争霸 (V204)"),
    ("kov2pemp", "三国战纪2 群雄争霸 帝王版"),
    ("kov2pfwll", "三国战纪2 群雄争霸 飞舞灵龙"),
    ("kov2pshpd", "三国战纪2 群雄争霸 神兵/风云版"),
    ("orlegend", "西游释厄传 (Oriental Legend)"),
    ("orlegendc", "西游释厄传 中文版"),
    ("olds", "西游释厄传 Super"),
    ("oldsplus", "西游释厄传 Super Plus"),
    ("olds100a", "西游释厄传 Super (V100)"),
    ("killbld", "傲剑狂刀 (Killing Blade)"),
    ("killbldp", "傲剑狂刀 Plus"),
    ("martmast", "形意拳 (Martial Masters)"),
    ("theglad", "神剑伏魔录 (The Gladiator)"),
    ("dmnfrnt", "魔域战线 (Demon Front)"),
    ("ddp2", "怒首领蜂2 蜂暴"),
    ("ddp3", "怒首领蜂 大往生"),
    ("espgal", "圣战之翼 (Espgaluda)"),
    ("ket", "绊地狱 (Ketsui)"),
    ("drgw2", "中国龙2 (Dragon World II)"),
    ("puzzli2", "魔幻方块2"),
    ("photoy2k", "大家来找碴 (Photo Y2K)"),
    ("svg", "圣魔世纪 (Spectral vs Generation)"),

    // --- Capcom CPS1 / CPS2 / CPS3 经典动作与格斗 ---
    ("dino", "恐龙快打 (Cadillacs and Dinosaurs)"),
    ("dinou", "恐龙快打 美版"),
    ("dinoj", "恐龙快打 日版"),
    ("wof", "三国志2 吞食天地 (Warriors of Fate)"),
    ("wofa", "三国志2 吞食天地 亚洲版"),
    ("wofj", "吞食天地2 赤壁之战 日版"),
    ("wofu", "三国志2 吞食天地 美版"),
    ("dynwar", "吞食天地1 (Dynasty Wars)"),
    ("ffight", "快打旋风 (Final Fight)"),
    ("captcomm", "名将 (Captain Commando)"),
    ("knights", "圆桌骑士 (Knights of the Round)"),
    ("kod", "龙王战士 (The King of Dragons)"),
    ("punisher", "惩罚者 (The Punisher)"),
    ("avsp", "异形大战铁血战士 (Alien vs. Predator)"),
    ("armwar", "装甲勇士 (Armored Warriors)"),
    ("batcir", "战斗回路 (Battle Circuit)"),
    ("ddtod", "龙与地下城 毁灭之塔"),
    ("ddsom", "龙与地下城 暗黑秘影"),
    ("ghouls", "大魔界村 (Ghouls'n Ghosts)"),
    ("strider", "出击飞龙 (Strider)"),
    ("mercs", "战场之狼2 (Mercs)"),
    ("willow", "风云际会 (Willow)"),
    ("msword", "魔法剑 (Magic Sword)"),
    ("cawing", "雌虎战机 (Carrier Air Wing)"),
    ("unsquad", "战区88 (U.N. Squadron)"),
    ("1941", "1941 反击战"),
    ("1944", "1944 征服世界"),
    ("19xx", "19XX 命运之战"),
    ("varth", "威虎战机 (Varth)"),
    ("progear", "能源之岚 (Progear)"),
    ("gigawing", "雷鸟之翼 (Giga Wing)"),
    ("mmatrix", "火星矩阵 (Mars Matrix)"),
    ("dimahoo", "疾风魔法大作战 (Dimahoo)"),
    ("ecofghtr", "环保战士 (Eco Fighters)"),
    ("sf2", "街头霸王2 (Street Fighter II)"),
    ("sf2ce", "街头霸王2 四大天王"),
    ("sf2hf", "街头霸王2 加速版"),
    ("ssf2", "超级街头霸王2"),
    ("ssf2t", "超级街头霸王2X"),
    ("sfa", "少年街霸 (Street Fighter Alpha)"),
    ("sfa2", "少年街霸2"),
    ("sfa3", "少年街霸3"),
    ("sfiii", "街头霸王3"),
    ("sfiii2", "街头霸王3 二度冲击"),
    ("sfiii3", "街头霸王3 三度冲击"),
    ("sfiii3nr1", "街头霸王3 三度冲击"),
    ("jojo", "JOJO的奇妙冒险"),
    ("jojoba", "JOJO的奇妙冒险 未来遗产"),
    ("redearth", "赤色大地 (Red Earth)"),
    ("warzard", "赤色大地 (War-Zard)"),
    ("xmcota", "X战警 磁场原子人"),
    ("msh", "漫威超级英雄"),
    ("xmvsf", "X战警对街霸"),
    ("mshvsf", "漫威英雄对街霸"),
    ("mvsc", "漫威对卡普空"),
    ("dstlk", "恶魔战士 (Darkstalkers)"),
    ("nwarr", "恶魔猎人 (Night Warriors)"),
    ("vsav", "恶魔救世主 (Vampire Savior)"),
    ("vsav2", "恶魔救世主2"),
    ("cybots", "机甲战士 (Cyberbots)"),
    ("sgemf", "口袋战士 (Super Gem Fighter)"),
    ("spf2t", "超级街霸方块2X"),
    ("megaman", "洛克人 力量对决"),
    ("megaman2", "洛克人2 力量战士"),
    ("pang3", "魔鬼气泡3"),
    ("3wonders", "三奇迹 (Three Wonders)"),
    ("nemo", "尼莫梦乡 (Nemo)"),
    ("mtwins", "双麟儿 (Mega Twins)"),
    ("forgottn", "失落的世界"),
    ("pnickj", "魔术泡泡"),

    // --- SNK NeoGeo 拳皇 / 合金弹头 / 侍魂 / 饿狼 ---
    ("mslug", "合金弹头 (Metal Slug)"),
    ("mslug2", "合金弹头2"),
    ("mslug2t", "合金弹头2 Turbo"),
    ("mslugx", "合金弹头X (Metal Slug X)"),
    ("mslug3", "合金弹头3"),
    ("mslug4", "合金弹头4"),
    ("mslug5", "合金弹头5"),
    ("kof94", "拳皇94 (The King of Fighters '94)"),
    ("kof95", "拳皇95"),
    ("kof96", "拳皇96"),
    ("kof97", "拳皇97"),
    ("kof97pls", "拳皇97 风云再起"),
    ("kof97oro", "拳皇97 大蛇版"),
    ("kof98", "拳皇98"),
    ("kof98um", "拳皇98 终极对决"),
    ("kof99", "拳皇99"),
    ("kof2000", "拳皇2000"),
    ("kof2001", "拳皇2001"),
    ("kof2002", "拳皇2002"),
    ("kof2002mp", "拳皇2002 魔法加强版"),
    ("kof2003", "拳皇2003"),
    ("svc", "SNK对卡普空 (SVC Chaos)"),
    ("samsho", "侍魂 (Samurai Shodown)"),
    ("samsho2", "真侍魂 霸王丸地狱变"),
    ("samsho3", "侍魂3 斩红郎无双剑"),
    ("samsho4", "侍魂4 天草降临"),
    ("samsho5", "侍魂零 (Samurai Shodown V)"),
    ("samsh5sp", "侍魂零 特别版"),
    ("lastblad", "月华剑士 (The Last Blade)"),
    ("lastbld2", "月华剑士2"),
    ("fatfury1", "饿狼传说"),
    ("fatfury2", "饿狼传说2"),
    ("fatfursp", "饿狼传说 特别版"),
    ("fatfury3", "饿狼传说3"),
    ("rbff1", "饿狼传说 实战"),
    ("rbff2", "饿狼传说 实战2"),
    ("rbffspec", "饿狼传说 实战特别版"),
    ("garou", "饿狼 群狼之证 (Garou: MOTW)"),
    ("aof", "龙虎之拳"),
    ("aof2", "龙虎之拳2"),
    ("aof3", "龙虎之拳外传"),
    ("wh1", "世界英雄"),
    ("wh2", "世界英雄2"),
    ("wh2j", "世界英雄2 Jet"),
    ("whp", "世界英雄 完美版"),
    ("sengoku", "战国传承"),
    ("sengoku2", "战国传承2"),
    ("sengoku3", "战国传承3 (Sengoku 3)"),
    ("blazstar", "闪亮之星 (Blazing Star)"),
    ("pulstar", "脉冲星 (Pulstar)"),
    ("sonicwi2", "四国战机2 (Aero Fighters 2)"),
    ("sonicwi3", "四国战机3 (Aero Fighters 3)"),
    ("shocktro", "突击骑兵 (Shock Troopers)"),
    ("shocktr2", "突击骑兵2"),
    ("spinmast", "风速小子 / 强尼大冒险"),
    ("nitd", "暗夜噩梦 (Nightmare in the Dark)"),
    ("zupapa", "祖帕帕 (Zupapa!)"),
    ("ctomaday", "番茄超人"),
    ("preisle2", "原始岛2"),
    ("wjammers", "超级飞盘 (Windjammers)"),
    ("turfmast", "高尔夫大师"),
    ("ssideki2", "得点王2"),
    ("ssideki3", "得点王3"),
    ("sdodgeb", "热血斗球传说"),
    ("pbobblen", "泡泡龙方块"),
    ("pbobbl2n", "泡泡龙方块2"),
    ("magdrop2", "魔法气泡2"),
    ("magdrop3", "魔法气泡3"),
    ("matrim", "豪血寺一族 斗婚"),
    ("rotd", "双截龙 龙吼 (Rage of the Dragons)"),
    ("doubledr", "双截龙 格斗版 (NeoGeo)"),
    ("kabukikl", "天外魔境真传"),
    ("wakuwak7", "火热火热7 (Waku Waku 7)"),
    ("ninjamas", "霸王忍法帖"),
    ("kizuna", "风云超级组合"),
    ("breakers", "爆裂人 (Breakers)"),
    ("breakrev", "爆裂人复仇"),
    ("bjourney", "蓝色之旅 (Blue's Journey)"),
    ("tophuntr", "顶尖猎人 (Top Hunter)"),
    ("nam1975", "越战1975"),
    ("mutnat", "异变国度"),
    ("roboarmy", "机甲神兵"),
    ("ncombat", "忍者突击队"),
    ("ncommand", "忍者指令"),
    ("viewpoin", "立体战机 (Viewpoint)"),
    ("lresort", "最后防线 (Last Resort)"),
    ("androdun", "安德罗战机"),
    ("strikers", "打击者1945 Plus"),
    ("s1945p", "打击者1945 Plus (NeoGeo)"),
    ("ganryu", "武藏严流记"),
    ("twinspri", "梦幻小妖精 (Twinkle Star Sprites)"),

    // --- Konami / Irem / Data East / Sega / Taito / Psikyo / Cave 经典 ---
    ("tmnt", "忍者神龟 (TMNT 4人街机)"),
    ("tmnt2", "忍者神龟2 时空武士"),
    ("simpsons", "辛普森一家 (4人街机)"),
    ("ssriders", "落日骑士 (Sunset Riders)"),
    ("xmen", "X战警 (Konami 4人街机)"),
    ("viostorm", "暴力风暴 (Violent Storm)"),
    ("metamorp", "变身忍者 (Metamorphic Force)"),
    ("mystwarr", "忍者棒球/神秘战士 (Mystic Warriors)"),
    ("asterix", "高卢英雄历险记"),
    ("bucky", "宇宙兔 (Bucky O'Hare)"),
    ("moo", "牛仔小霸王 (Wild West C.O.W.-Boys)"),
    ("vendetta", "复仇者 / 街头霸王清版"),
    ("crimfght", "罪恶斗士"),
    ("contra", "街机魂斗罗 (Contra)"),
    ("scontra", "街机超级魂斗罗"),
    ("aliens", "异形 (Konami)"),
    ("gradius", "宇宙巡航机"),
    ("salamand", "沙罗曼蛇 (Salamander)"),
    ("twinbee", "兵蜂 (TwinBee)"),
    ("hook", "铁钩船长 (Hook)"),
    ("nbbatman", "忍者棒球 (Ninja Baseball Bat Man)"),
    ("ucops", "暴力刑警 (Undercover Cops)"),
    ("gunforce", "武装部队 (GunForce)"),
    ("gunforc2", "武装部队2 (合金弹头前身)"),
    ("inthunt", "海底大战争 (In The Hunt)"),
    ("rtype", "异形战机 (R-Type)"),
    ("rtype2", "异形战机2"),
    ("rtypeleo", "异形战机 Leo"),
    ("btoads", "忍者蛙 (Battletoads)"),
    ("snowbros", "雪人兄弟 (Snow Bros.)"),
    ("snowbro2", "雪人兄弟2"),
    ("snowbro3", "雪人兄弟3"),
    ("bublbobl", "泡泡龙 (Bubble Bobble)"),
    ("rbisland", "彩虹岛"),
    ("newzeal", "新西兰故事"),
    ("liquidk", "水孩子"),
    ("darius", "大流士战机"),
    ("dariusg", "大流士外传"),
    ("metalb", "合金黑鹰"),
    ("elevator", "电梯大战"),
    ("elvactr", "电梯大战 归来"),
    ("raiden", "雷电 (Raiden)"),
    ("raiden2", "雷电2"),
    ("raidendx", "雷电DX"),
    ("rdft", "雷电战机"),
    ("rdft2", "雷电战机2"),
    ("rfjet", "雷电战机 Jet"),
    ("s1945", "彩京 打击者1945"),
    ("s1945ii", "彩京 打击者1945 II"),
    ("s1945iii", "彩京 打击者1945 III"),
    ("gunbird", "武装飞鸟 (Gunbird)"),
    ("gunbird2", "武装飞鸟2"),
    ("tengai", "战国之刃 (Sengoku Blade)"),
    ("samuraia", "战国ACE"),
    ("dragnblz", "龙之光辉 (Dragon Blaze)"),
    ("soldivide", "太阳表决"),
    ("donpachi", "首领蜂"),
    ("ddonpach", "怒首领蜂"),
    ("esprade", "长空超少年 (ESP Ra.De.)"),
    ("guwange", "狱门山物语 (Guwange)"),
    ("feversos", "弹铳 (Fever SOS)"),
    ("batsugun", "疯狂枪支 (Batsugun)"),
    ("truxton", "达人王前作 (Truxton)"),
    ("truxton2", "达人王 (Truxton II)"),
    ("outzone", "异域战将 (Out Zone)"),
    ("fixeight", "地狱英雄传说 (FixEight)"),
    ("ddragon", "双截龙 (Double Dragon)"),
    ("ddragon2", "双截龙2"),
    ("ddragon3", "双截龙3"),
    ("goldnaxe", "战斧 (Golden Axe)"),
    ("ga2", "战斧2 死亡毒蛇复仇"),
    ("altbeast", "兽王记"),
    ("shinobi", "超级忍 (Shinobi)"),
    ("shdancer", "影舞者 (Shadow Dancer)"),
    ("outrun", "超越 (Out Run)"),
    ("aburner2", "冲破火网2"),
    ("spidman", "蜘蛛侠 (Sega 4人街机)"),
    ("ddcrew", "暴徒清除队"),
    ("baddudes", "龙行忍者 (Bad Dudes)"),
    ("robocop", "机械战警 (RoboCop)"),
    ("robocop2", "机械战警2"),
    ("cninja", "战斗原始人 (Caveman Ninja)"),
    ("joemacr", "战斗原始人 归来"),
    ("tumblep", "吸尘器小子 (Tumble Pop)"),
    ("dietgo", "减肥大作战"),
    ("boogwing", "魔法师与妖怪"),
    ("edrandy", "悬崖勒马"),
    ("ninjak", "忍者小子"),
    ("shadoww", "忍者龙剑传 街机版"),
    ("gaiden", "忍者龙剑传 街机版"),
    ("toki", "猿人泰山 / 吐口水猴"),
    ("pang", "魔鬼气泡 (Pang)"),
    ("spang", "超级魔鬼气泡"),
    ("bbmanw", "炸弹人世界"),
    ("bombjack", "炸弹杰克"),
    ("pacman", "吃豆人 (Pac-Man)"),
    ("mspacman", "吃豆人小姐"),
    ("galaga", "小蜜蜂 (Galaga)"),
    ("dkong", "大金刚 (Donkey Kong)"),
    ("arkanoid", "打砖块 (Arkanoid)"),
    ("mk", "真人快打 (Mortal Kombat)"),
    ("mk2", "真人快打2"),
    ("mk3", "真人快打3"),
    ("umk3", "终极真人快打3"),
    ("nbajam", "NBA Jam 街头篮球"),
    ("nbajamte", "NBA Jam 锦标赛版"),
    ("gauntlet", "圣铠传说 (4人)"),
    ("gaunt2", "圣铠传说2"),
    ("rampage", "狂暴巨兽"),
    ("tekken", "铁拳"),
    ("tekken2", "铁拳2"),
    ("tekken3", "铁拳3"),
    ("soulclbr", "灵魂能力"),
    ("bloodbro", "血兄弟 (Blood Bros.)"),
    ("cabal", "卡巴尔 / 魔鬼司令"),
    ("wildfang", "野性之牙 / 虎胆龙威"),
    ("sailormn", "美少女战士 街机版"),
    ("puckman", "吃豆人 日版"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_builtin_arcade_names_and_clones() {
        assert_eq!(
            lookup_builtin_arcade_name("dino").as_deref(),
            Some("恐龙快打 (Cadillacs and Dinosaurs)")
        );
        assert_eq!(
            lookup_builtin_arcade_name("mslugx").as_deref(),
            Some("合金弹头X (Metal Slug X)")
        );
        assert_eq!(
            lookup_builtin_arcade_name("kovshp").as_deref(),
            Some("三国战纪 风云再起")
        );
        assert_eq!(
            lookup_builtin_arcade_name("kov2199").as_deref(),
            Some("三国战纪2 (V199)")
        );
    }

    #[test]
    fn parses_emuelec_gamelist_xml() {
        let xml = r#"<?xml version="1.0"?>
<gameList>
  <game>
    <path>./dino.zip</path>
    <name>恐龙快打 &amp; 强化版</name>
  </game>
</gameList>"#;
        let list = parse_gamelist_xml(xml);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].0, "./dino.zip");
        assert_eq!(list[0].1, "恐龙快打 & 强化版");
    }
}
