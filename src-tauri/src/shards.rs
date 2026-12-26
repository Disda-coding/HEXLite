//! 属性碎片（属性锻造器 / 超级粉丝 21 级等奖励）识别与适配度推荐。
//!
//! 海克斯大乱斗的属性锻造器与「超级粉丝」21 级奖励给的是**属性碎片三选一**
//! （技能急速碎片、暴击碎片、力量碎片…），卡面排版与强化符文三选一相同，
//! 但不是强化符文、没有胜率统计。这里：
//! 1. 提供全部碎片中文名（含 OCR 常见别名），由 `Catalog::finalize` 注入识别目录；
//! 2. 按英雄（官方定位标签 + 信息面板 + 当前版本常用出装）算每枚碎片的适配分，
//!    只用于同一轮三选一内部排序，不伪造胜率数据。
use crate::catalog::Catalog;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

/// 注入 `Catalog.augments` 时使用的 id 段（9_700_000 起），与真实符文/官方占位 id 不冲突
pub const SHARD_ID_BASE: u64 = 9_700_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShardKind {
    Haste,
    Ap,
    Armor,
    Ad,
    AttackSpeed,
    Crit,
    Hp,
    Lethality,
    MagicPen,
    MagicResist,
    Might,
    Swift,
    Unbreakable,
    PctArmorPen,
    PctMagicPen,
    HpPct,
    MoveSpeed,
    Omnivamp,
    HealShield,
    Tenacity,
    CritDamage,
}

pub struct ShardDef {
    pub name: &'static str,
    /// 卡片上展示的属性说明（不写具体数值：同名碎片分白银/黄金/棱彩三档，OCR 标题不带档位）
    pub detail: &'static str,
    pub aliases: &'static [&'static str],
    pub kind: ShardKind,
}

pub const SHARDS: &[ShardDef] = &[
    ShardDef { name: "技能急速碎片", detail: "技能急速", aliases: &[], kind: ShardKind::Haste },
    ShardDef { name: "法术强度碎片", detail: "法术强度", aliases: &[], kind: ShardKind::Ap },
    ShardDef { name: "护甲碎片", detail: "额外护甲", aliases: &[], kind: ShardKind::Armor },
    ShardDef { name: "攻击力碎片", detail: "额外攻击力", aliases: &[], kind: ShardKind::Ad },
    ShardDef { name: "攻击速度碎片", detail: "额外攻击速度", aliases: &[], kind: ShardKind::AttackSpeed },
    ShardDef { name: "暴击碎片", detail: "暴击几率", aliases: &[], kind: ShardKind::Crit },
    ShardDef { name: "生命值碎片", detail: "额外生命值", aliases: &[], kind: ShardKind::Hp },
    ShardDef { name: "穿甲碎片", detail: "穿甲", aliases: &[], kind: ShardKind::Lethality },
    ShardDef { name: "法术穿透碎片", detail: "固定法术穿透", aliases: &["法穿碎片"], kind: ShardKind::MagicPen },
    ShardDef { name: "魔法抗性碎片", detail: "额外魔法抗性", aliases: &["魔抗碎片"], kind: ShardKind::MagicResist },
    ShardDef { name: "力量碎片", detail: "攻击力 + 法术强度", aliases: &[], kind: ShardKind::Might },
    ShardDef { name: "迅捷碎片", detail: "攻击速度 + 技能急速", aliases: &[], kind: ShardKind::Swift },
    ShardDef { name: "坚不可摧碎片", detail: "额外护甲 + 魔法抗性", aliases: &[], kind: ShardKind::Unbreakable },
    ShardDef { name: "百分比护甲穿透碎片", detail: "百分比护甲穿透", aliases: &["护甲穿透碎片", "百分比穿甲碎片"], kind: ShardKind::PctArmorPen },
    ShardDef { name: "百分比法术穿透碎片", detail: "百分比法术穿透", aliases: &["百分比法穿碎片"], kind: ShardKind::PctMagicPen },
    ShardDef { name: "生命与体型碎片", detail: "最大生命 + 体型", aliases: &["生命值和体型碎片"], kind: ShardKind::HpPct },
    ShardDef { name: "移动速度碎片", detail: "额外移动速度", aliases: &[], kind: ShardKind::MoveSpeed },
    ShardDef { name: "全能吸血碎片", detail: "全能吸血", aliases: &[], kind: ShardKind::Omnivamp },
    ShardDef { name: "治疗与护盾强度碎片", detail: "治疗与护盾强度", aliases: &["治疗和护盾强度碎片"], kind: ShardKind::HealShield },
    ShardDef { name: "韧性碎片", detail: "韧性", aliases: &[], kind: ShardKind::Tenacity },
    ShardDef { name: "暴击伤害碎片", detail: "暴击伤害", aliases: &[], kind: ShardKind::CritDamage },
];

fn norm(s: &str) -> String {
    crate::catalog::normalize(s)
}

/// 归一化后的文本精确命中某枚碎片（含常见别名）
pub fn canonical(raw: &str) -> Option<&'static ShardDef> {
    let q = norm(raw);
    if q.is_empty() {
        return None;
    }
    SHARDS
        .iter()
        .find(|d| norm(d.name) == q || d.aliases.iter().any(|a| norm(a) == q))
}

pub fn by_name(name: &str) -> Option<&'static ShardDef> {
    let q = norm(name);
    SHARDS
        .iter()
        .find(|d| norm(d.name) == q || d.aliases.iter().any(|a| norm(a) == q))
}

/// 返回该碎片在英雄出装下的适配分；未知名字返回 None
pub fn score(catalog: &Catalog, hero: Option<u64>, name: &str) -> Option<f64> {
    let def = by_name(name)?;
    let p = profile(catalog, hero);
    Some(p.score(def.kind))
}

pub fn detail(name: &str) -> Option<&'static str> {
    by_name(name).map(|d| d.detail)
}

// ---------------- 英雄画像 ----------------

#[derive(Deserialize)]
struct RoleInfo {
    tags: Vec<String>,
    attack: i32,
    magic: i32,
    defense: i32,
}

fn roles() -> &'static HashMap<u64, RoleInfo> {
    static CELL: OnceLock<HashMap<u64, RoleInfo>> = OnceLock::new();
    CELL.get_or_init(|| {
        serde_json::from_str(include_str!("../data/champion_roles.json")).unwrap_or_default()
    })
}

/// 装备静态属性表：[ad, ap, 攻速%, 暴击%, 生命, 护甲, 魔抗]
fn item_profiles() -> &'static HashMap<u32, [f32; 7]> {
    static CELL: OnceLock<HashMap<u32, [f32; 7]>> = OnceLock::new();
    CELL.get_or_init(|| {
        serde_json::from_str(include_str!("../data/item_profiles.json")).unwrap_or_default()
    })
}

#[derive(Debug, Clone, Copy)]
struct HeroProfile {
    ad: f64,
    ap: f64,
    attack_speed: f64,
    crit: f64,
    tank: f64,
    support: f64,
    haste: f64,
    omnivamp: f64,
    tenacity: f64,
}

fn clamp1(v: f64) -> f64 {
    v.clamp(0.05, 1.0)
}

impl HeroProfile {
    fn neutral() -> Self {
        HeroProfile {
            ad: 0.40,
            ap: 0.40,
            attack_speed: 0.30,
            crit: 0.18,
            tank: 0.38,
            support: 0.10,
            haste: 0.50,
            omnivamp: 0.35,
            tenacity: 0.42,
        }
    }

    /// 单属性适配分：属性价值（文章/理财基准，按白银档金币价值/10）× 英雄偏向系数
    fn score(&self, kind: ShardKind) -> f64 {
        let f = |aff: f64| 0.45 + 0.8 * clamp1(aff);
        let might = 38.5 * (8.0 / 11.0) * f(self.ad) + 30.0 * (12.0 / 15.0) * f(self.ap);
        let swift = 27.5 * (10.0 / 11.0) * f(self.attack_speed) + 55.0 * (8.0 / 11.0) * f(self.haste);
        let unbreak =
            24.0 * (10.0 / 12.0) * f(self.tank) + 28.0 * (10.0 / 14.0) * f(self.tank);
        let move_speed = 117.0 * (0.55 + 0.45 * self.tank.max(self.support).max(0.4));
        match kind {
            ShardKind::Haste => 55.0 * f(self.haste),
            ShardKind::Ap => 30.0 * f(self.ap),
            ShardKind::Armor => 24.0 * f(self.tank),
            ShardKind::Ad => 38.5 * f(self.ad),
            ShardKind::AttackSpeed => 27.5 * f(self.attack_speed),
            // 暴击的边际收益随已有暴击/暴伤放大（后期 ADC 8% 暴击 ≈ 十几点攻击力），
            // 基准权重比静态金币价值（320/10）略高
            ShardKind::Crit => 44.0 * f(self.crit),
            ShardKind::Hp => 29.3 * f(self.tank),
            ShardKind::Lethality => 24.0 * f(self.ad),
            ShardKind::MagicPen => 36.9 * f(self.ap),
            ShardKind::MagicResist => 28.0 * f(self.tank),
            ShardKind::Might => might,
            ShardKind::Swift => swift,
            ShardKind::Unbreakable => unbreak,
            ShardKind::PctArmorPen => 72.9 * f(self.ad),
            ShardKind::PctMagicPen => 80.8 * f(self.ap),
            ShardKind::HpPct => 90.0 * f(self.tank),
            ShardKind::MoveSpeed => move_speed,
            ShardKind::Omnivamp => 60.0 * f(self.omnivamp),
            ShardKind::HealShield => 125.0 * (0.30 + 0.70 * self.support),
            ShardKind::Tenacity => 31.0 * f(self.tenacity),
            ShardKind::CritDamage => 60.0 * f(self.crit),
        }
    }
}

fn build_sums(catalog: &Catalog, hero: u64) -> [f64; 7] {
    let mut out = [0.0f64; 7];
    let Some(ci) = catalog.items.get(&hero) else { return out };
    // 与出装窗同口径：取当前版本常用出装里胜率靠前的 6 件（过滤样本过少的）
    let mut list: Vec<&crate::catalog::ItemStat> =
        ci.resg.iter().filter(|s| s.games >= 500).collect();
    list.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
    let tbl = item_profiles();
    for s in list.into_iter().take(6) {
        if let Some(p) = tbl.get(&s.id) {
            for i in 0..7 {
                out[i] += p[i] as f64;
            }
        }
    }
    out
}

fn profile(catalog: &Catalog, hero: Option<u64>) -> HeroProfile {
    let Some(h) = hero else { return HeroProfile::neutral() };
    let b = build_sums(catalog, h);
    let (b_ad, b_ap, b_as, b_crit, b_hp, b_ar, b_mr) =
        (b[0], b[1], b[2], b[3], b[4], b[5], b[6]);
    let r = roles().get(&h);
    let tags: Vec<&str> = r.map(|r| r.tags.iter().map(|s| s.as_str()).collect()).unwrap_or_default();
    let has = |t: &str| tags.contains(&t);
    let (attack, magic, defense) = r.map(|r| (r.attack as f64, r.magic as f64, r.defense as f64)).unwrap_or((5.0, 5.0, 4.0));

    let tot = b_ad + b_ap;
    let ad_share = if tot > 0.0 { b_ad / (tot + 1.0) } else { (0.3 + (attack - magic) * 0.08).clamp(0.0, 1.0) };
    let ap_share = if tot > 0.0 { b_ap / (tot + 1.0) } else { (0.3 + (magic - attack) * 0.08).clamp(0.0, 1.0) };

    // 暴击转化被动（亚索/永恩/蛮王）：暴击率对他们是双倍/额外收益
    let crit_passive = matches!(h, 157 | 777 | 23);
    let crit_bonus = if crit_passive { 0.60 } else { 0.0 };

    HeroProfile {
        ad: clamp1(
            0.12 + 0.75 * ad_share
                + if has("Marksman") { 0.12 } else { 0.0 }
                + if has("Fighter") { 0.08 } else { 0.0 }
                + if has("Assassin") && attack >= magic { 0.12 } else { 0.0 }
                + (attack - magic).max(0.0) * 0.035,
        ),
        ap: clamp1(
            0.12 + 0.75 * ap_share
                + if has("Support") { 0.12 } else { 0.0 }
                + if has("Mage") && ap_share > 0.3 { 0.08 } else { 0.0 }
                + if has("Assassin") && magic > attack { 0.12 } else { 0.0 }
                + (magic - attack).max(0.0) * 0.035,
        ),
        crit: clamp1(
            0.05 + (b_crit / 75.0) * 0.65
                + if has("Marksman") { 0.35 } else { 0.0 }
                + if has("Fighter") || has("Assassin") { 0.05 } else { 0.0 }
                + crit_bonus,
        ),
        attack_speed: clamp1(
            0.05 + (b_as / 120.0) * 0.45
                + if has("Marksman") { 0.38 } else { 0.0 }
                + if has("Fighter") { 0.12 } else { 0.0 }
                + if has("Assassin") && attack >= magic { 0.06 } else { 0.0 },
        ),
        tank: clamp1(
            (b_hp / 2500.0) * 0.35
                + (b_ar / 200.0) * 0.25
                + (b_mr / 150.0) * 0.20
                + if has("Tank") { 0.45 } else { 0.0 }
                + if has("Fighter") { 0.15 } else { 0.0 }
                + (defense - 5.0).max(0.0) * 0.03,
        ),
        support: clamp1(if has("Support") { 0.90 } else { 0.0 } + if has("Mage") && has("Support") { 0.08 } else { 0.0 }),
        haste: clamp1(
            0.25 + 0.35 * ap_share
                + if has("Support") { 0.25 } else { 0.0 }
                + if has("Mage") && ap_share > 0.3 { 0.12 } else { 0.0 }
                + if has("Tank") { 0.10 } else { 0.0 }
                + if has("Fighter") { 0.05 } else { 0.0 },
        ),
        omnivamp: clamp1(
            0.15 + 0.35 * clamp1(
                0.12 + 0.75 * ad_share
                    + if has("Marksman") { 0.12 } else { 0.0 }
                    + if has("Fighter") { 0.08 } else { 0.0 }
                    + if has("Assassin") && attack >= magic { 0.12 } else { 0.0 }
                    + (attack - magic).max(0.0) * 0.035,
            )
                + if has("Fighter") { 0.18 } else { 0.0 }
                + if has("Tank") { 0.12 } else { 0.0 }
                + if has("Assassin") { 0.10 } else { 0.0 }
                + if has("Marksman") { 0.10 } else { 0.0 },
        ),
        tenacity: clamp1(0.30 + 0.45 * clamp1(
            (b_hp / 2500.0) * 0.35
                + (b_ar / 200.0) * 0.25
                + (b_mr / 150.0) * 0.20
                + if has("Tank") { 0.45 } else { 0.0 }
                + if has("Fighter") { 0.15 } else { 0.0 }
                + (defense - 5.0).max(0.0) * 0.03,
        ) + if has("Fighter") { 0.10 } else { 0.0 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ChampionItems, ItemStat};

    fn cat_with(hero: u64, items: &[u32]) -> Catalog {
        let mut c = Catalog::default();
        let resg = items
            .iter()
            .enumerate()
            .map(|(i, &id)| ItemStat { id, games: 50_000, wr: 0.55 - i as f64 * 0.01, pr: 0.2, score: None, delta: None })
            .collect();
        c.items.insert(hero, ChampionItems { resg, ..Default::default() });
        c
    }

    #[test]
    fn shard_table_covers_observed_names_and_aliases() {
        for n in [
            "技能急速碎片", "法术强度碎片", "护甲碎片", "攻击力碎片", "攻击速度碎片", "暴击碎片",
            "生命值碎片", "穿甲碎片", "法术穿透碎片", "魔法抗性碎片", "力量碎片", "迅捷碎片",
            "坚不可摧碎片", "移动速度碎片", "全能吸血碎片",
        ] {
            assert!(by_name(n).is_some(), "缺碎片: {n}");
        }
        assert_eq!(canonical("法穿碎片").map(|d| d.name), Some("法术穿透碎片"));
        assert_eq!(canonical("魔抗碎片").map(|d| d.name), Some("魔法抗性碎片"));
        assert!(by_name("暴击律动").is_none());
    }

    #[test]
    fn shard_scores_follow_hero_build() {
        // 炽炎雏龙：AD 暴击流出装（无尽/多米尼克…）；法强碎片不该高
        let smolder = cat_with(901, &[3031, 3036, 6672, 3153]);
        let (crit, ap, armor) = (
            score(&smolder, Some(901), "暴击碎片").unwrap(),
            score(&smolder, Some(901), "法术强度碎片").unwrap(),
            score(&smolder, Some(901), "护甲碎片").unwrap(),
        );
        assert!(crit > ap, "AD 暴击英雄暴击应高于法强: {crit} vs {ap}");
        assert!(crit > armor);

        // 琴瑟仙女：辅助 AP（香炉/流水法杖）；治疗护盾、技能急速应高于穿甲
        let sona = cat_with(37, &[6616, 3504, 6617]);
        let heal = score(&sona, Some(37), "治疗与护盾强度碎片").unwrap();
        let leth = score(&sona, Some(37), "穿甲碎片").unwrap();
        assert!(heal > leth, "辅助治疗护盾应高于穿甲: {heal} vs {leth}");

        // 熔岩巨兽：纯肉出装；坦度碎片应高于法强
        let malph = cat_with(54, &[3110, 3143, 3083, 4401]);
        let armor = score(&malph, Some(54), "护甲碎片").unwrap();
        let ap = score(&malph, Some(54), "法术强度碎片").unwrap();
        assert!(armor > ap, "肉坦护甲应高于法强: {armor} vs {ap}");

        // 未知英雄：仍给出可排序的分，不 panic
        let (a, b) = (
            score(&smolder, None, "力量碎片").unwrap(),
            score(&smolder, Some(999_999), "力量碎片").unwrap(),
        );
        assert!(a > 0.0 && b > 0.0);
        assert!(score(&smolder, Some(901), "不存在的碎片").is_none());
    }

    #[test]
    fn shards_are_injected_into_catalog_and_recognized() {
        use crate::matcher::match_augment;
        let mut c = Catalog::default();
        c.finalize();
        let count = c.augments.len();
        assert!(count >= SHARDS.len());
        // 幂等：重复 finalize 不再追加
        c.finalize();
        assert_eq!(c.augments.len(), count);

        for raw in ["技能急速碎片", "暴击碎片", "力量碎片", "魔法抗性碎片", "移动速度碎片"] {
            let m = match_augment(raw, 0.9, &c, 78.0).expect(raw);
            let a = &c.augments[m.augment_index];
            assert!(a.shard, "{raw} 应命中碎片条目");
            assert_eq!(a.name, raw);
        }
        // 实测 OCR 错字（法木穿透碎片）仍能靠模糊匹配命中
        let m = match_augment("法木穿透碎片", 0.9, &c, 78.0).expect("typo shard");
        assert_eq!(c.augments[m.augment_index].name, "法术穿透碎片");
        // 过短的残字（两个字）不能凑到碎片名上
        let short = match_augment("暴击", 0.9, &c, 78.0);
        assert!(short.map(|m| c.augments[m.augment_index].shard) != Some(true));
    }

    #[test]
    fn recommend_tags_shard_candidates_with_rank_and_detail() {
        use crate::recommender::{recommend, Options};
        let mut c = cat_with(901, &[3031, 3036, 6672, 3153]);
        c.finalize();
        let idx = |name: &str| c.augments.iter().position(|a| a.name == name).unwrap();
        let slots = vec![Some(idx("技能急速碎片")), Some(idx("暴击碎片")), Some(idx("力量碎片"))];
        let rec = recommend(&c, slots, &Options { hero_id: Some(901), stage: 1, round: 1 });
        assert_eq!(rec.candidates.len(), 3);
        for cand in &rec.candidates {
            assert_eq!(cand.kind, "shard");
            assert!(!cand.detail.is_empty());
            assert!(cand.rank >= 1 && cand.rank <= 3);
            assert!(["推荐", "可用", "备选"].contains(&cand.label.as_str()));
        }
        // rank 1 = 分最高，按 slot 顺序返回
        let top = rec.candidates.iter().max_by(|a, b| a.score.partial_cmp(&b.score).unwrap()).unwrap();
        assert_eq!(top.rank, 1);
        assert_eq!(top.label, "推荐");
        // 该英雄是 AD 暴击流：暴击碎片应排在法术强度类（这里以法强为对照的排名）
        let crit_rank = rec.candidates.iter().find(|c| c.name == "暴击碎片").unwrap().rank;
        assert_eq!(crit_rank, 1, "炽炎雏龙 AD 暴击流应把暴击排第一");
    }
}
