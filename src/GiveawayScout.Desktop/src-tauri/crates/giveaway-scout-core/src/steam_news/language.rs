//! Conservative phrase matching. Prices, release dates and "free until"
//! alone also occur in ordinary sales, demos, patch notes and cross-promotion.
use super::{
    Post, Verdict,
    dates::{self, When},
};
use regex::Regex;
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $($part:literal),+ $(,)?) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!($($part),+)).unwrap());
    };
}

pattern!(
    SWITCH,
    r"\b(?:free(?:[ -]to[ -]play)?|f2p)[ -]to[ -](?:(?:a )?(?:paid|premium)\b|[$€£]\d|\d+[.,]\d+ (?:eur|usd|gbp))",
    r"|\b(?:going|go(?:es)?|becoming|becomes?|turns?|switch(?:es|ing)? to|transition(?:s|ing)? to) (?:paid|premium)\b",
    r"|\b(?:become|becomes|becoming|will be|into|make [^.!?]{1,60}) a (?:paid|premium) (?:game|title)\b",
    r"|\bswitch(?:es|ing)? [^.!?]{1,60} to paid\b",
    r"|станет платной|сделает [^.!?]{1,60} платной|с бесплатной на платную",
    r"|(?:从免费)?转为付费|(?:無料から)?有料になります|무료에서 유료로 바뀝니다",
);
pattern!(
    EXCLUDE,
    r"\b(?:paid to free|no plans|not planning|no longer plan|not going|won't|will not|never|",
    r"has (?:officially )?(?:transitioned|moved)|is now|now available as|switched from|",
    r"changed from|might|considering|what if|poll|survey|permanently free|",
    r"demo|dlc|skins?|content pack|add ons?|cosmetics?|expansions?|free weekend|weekend trial|",
    r"subscription|season pass|our other game|another game|previously|originally planned|",
    r"демоверсия|дополнение|не станет|опрос)\b",
    r"|不会转为付费|有料になりません|유료화하지 않",
);
pattern!(
    TENTATIVE,
    r"\b(?:tentative(?:ly)?|provisional(?:ly)?|targeting|aiming|subject to (?:change|valve's approval)|may change|",
    r"предварительно|ориентировочно|возможен перенос)\b|暂定|仮予定|잠정",
);
pattern!(
    CANCEL,
    r"\b(?:(?:paid transition|free[ -]to[ -]paid(?: transition)?|transition to paid) (?:is |has been )?cancell?ed",
    r"|cancell?(?:ed|ing) (?:the |our )?(?:switch|transition|move) (?:from free )?to paid",
    r"|will (?:no longer|not) (?:go paid|become a paid game)",
    r"|переход на платную модель отмен[её]н)\b",
    r"|\bwill remain free\.?$",
    r"|取消转为付费|有料化を中止|유료 전환 취소",
);
pattern!(
    POSTPONE,
    r"\b(?:paid transition|free[ -]to[ -]paid(?: transition)?|transition to paid|переход на платную модель)\b",
);
pattern!(
    DELAY,
    r"postponed|delayed|rescheduled|moved to|перенес[её]н|отложен"
);
pattern!(
    NOT_DATE,
    r"(?:\bafter|\bbefore|\bby|\buntil|\baround|\blate|\bthrough|\boriginally|\bпосле|\bдо|\bоколо)\s*$",
);
pattern!(
    LINK,
    r"^(?:\s*(?:[,:@|–—-]|(?:transition )?scheduled (?:date|for)|schedule update|switching|transition|",
    r"on|starting|from|as of|to|date|is|set for|scheduled for|(?:is |has been )?(?:postponed|rescheduled|delayed) (?:to|until)|",
    r"с|на|mon(?:day)?|tue(?:sday)?|wed(?:nesday)?|thu(?:rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?))+\s*$",
);
pattern!(
    UNRELATED,
    r"release|launch|drops|leaves|update|grab|claim|before|after|end[s ]|выйдет|релиз|после|发售|推出|上线|発売|リリース|출시|之后|以降|이후"
);
pattern!(TAGS, r"\[[^\]\n]{1,400}\]|<[^>\n]{1,400}>");
pattern!(BREAKS, r"[。！？!?;\r\n]+|\.\s+");
pattern!(
    MARKUP_BLOCK,
    r"(?i)\[/(?:p|h[1-6]|list|table)\]|</(?:p|h[1-6]|div)>|<br\s*/?>"
);
pattern!(
    SUBJECT,
    r"(?:^| )(?:the game|this game|our game|the title|the first game|игра|игры)(?: (?:is|will|will be|will (?:change|transition) from|is scheduled to transition from|goes from|changes from|from|is going to))?$"
);

fn normalized(s: &str) -> String {
    s.replace(['‑', '‐'], "-")
        .replace('’', "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub(super) fn candidate<'a>(parts: impl Iterator<Item = &'a str>) -> bool {
    let text = normalized(&parts.collect::<Vec<_>>().join(" "));
    SWITCH.is_match(&text)
        || CANCEL.is_match(&text)
        || (POSTPONE.is_match(&text) && DELAY.is_match(&text))
}

fn belongs(clause: &str, before: &str, game: &str) -> bool {
    if game
        .split(" / ")
        .map(|part| part.split_once(": ").map_or(part, |(base, _)| base))
        .any(|part| !part.is_empty() && clause.contains(part))
    {
        return true;
    }
    let subject = before.trim_end_matches([' ', ':', ',', '–', '—', '-']);
    // In a generic announcement the application is implicit. Reject named
    // third-party subjects rather than inferring them from the feed owner.
    matches!(
        subject,
        "" | "game" | "from" | "moving from" | "switch from" | "transition from"
    ) || SUBJECT.is_match(subject)
        || [
            "notice: transition from",
            "notice",
            "update",
            "reminder",
            "переход",
            "游戏将",
            "游戏将在",
        ]
        .iter()
        .any(|term| subject.ends_with(term))
}

fn revision_belongs(sentence: &str, trigger: &regex::Match<'_>, game: &str) -> bool {
    let before = &sentence[..trigger.start()];
    let after = &sentence[trigger.end()..];
    // The trigger itself can include "will not". Exclusions on either
    // side still matter, particularly references to other games or DLC.
    if EXCLUDE.is_match(before) || EXCLUDE.is_match(after) {
        return false;
    }
    if trigger.as_str().starts_with("will remain free") && before.is_empty() {
        return false;
    }
    belongs(sentence, before, game)
        || matches!(
            before.trim(),
            "the" | "our" | "we" | "we are" | "we have" | "we've" | "we're"
        )
}

fn relevant(text: &str, start: usize, end: usize, day: &When) -> bool {
    let prefix = &text[text.floor_char_boundary(day.first.saturating_sub(80))..day.first];
    if NOT_DATE.is_match(prefix) {
        return false;
    }
    if day.first >= end {
        let join = &text[end..day.first];
        return join.len() < 90 && (join.trim().is_empty() || LINK.is_match(join));
    }
    if day.last > start {
        return false;
    }
    let join = &text[day.last..start];
    join.len() <= 300 && join.chars().count() <= 75 && !UNRELATED.is_match(join)
}

pub(super) fn classify(post: &Post, title: &str) -> Verdict {
    let content = format!("{}\n{}", post.title, post.contents);
    let blocks = MARKUP_BLOCK.replace_all(&content, "\n");
    let plain = TAGS.replace_all(&blocks, " ");
    let game = normalized(title);
    let mut matched: Option<When> = None;
    let mut postponed = false;
    let mut tentative = false;
    for s in BREAKS.split(&plain) {
        let sentence = normalized(s);
        if let Some(trigger) = CANCEL.find(&sentence)
            && revision_belongs(&sentence, &trigger, &game)
        {
            return Verdict::Cancelled {
                gid: post.gid.clone(),
                published: post.date,
            };
        }
        if EXCLUDE.is_match(&sentence) {
            continue;
        }
        let trigger = if let Some(trigger) = POSTPONE.find(&sentence)
            && DELAY.is_match(&sentence)
            && revision_belongs(&sentence, &trigger, &game)
        {
            postponed = true;
            trigger
        } else if let Some(trigger) = SWITCH.find(&sentence)
            && belongs(&sentence, &sentence[..trigger.start()], &game)
        {
            trigger
        } else {
            continue;
        };
        for day in dates::find(&sentence, post.date) {
            if !relevant(&sentence, trigger.start(), trigger.end(), &day) {
                continue;
            }
            if let Some(saved) = &matched {
                if saved.date != day.date
                    || (saved.at.is_some() && day.at.is_some() && saved.at != day.at)
                {
                    return Verdict::Unknown;
                }
                if saved.at.is_some() {
                    continue;
                }
            }
            tentative |= TENTATIVE.is_match(&sentence);
            matched = Some(day);
        }
    }
    match matched {
        Some(when) => Verdict::Transition {
            gid: post.gid.clone(),
            published: post.date,
            date: when.date.to_string(),
            at_utc: when.at,
            tentative,
        },
        None if postponed => Verdict::Undated {
            gid: post.gid.clone(),
            published: post.date,
        },
        None => Verdict::Unknown,
    }
}
