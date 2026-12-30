// SPDX-License-Identifier: MIT
//! Counter styles: the numbers and symbols that list markers show, from
//! `@counter-style` rules and from the styles that CSS defines.
//!
//! <https://drafts.csswg.org/css-counter-styles-3/>

use std::borrow::Cow;

use style::{
    Atom,
    counter_style::{
        CounterBound, CounterRange, CounterStyle, CounterStyleRule, Symbol, Symbols, SymbolsType,
        System,
    },
    servo_arc::Arc,
    shared_lock::Locked,
    stylist::Stylist,
    values::specified::Integer,
};
use vellium_types::NodeId;

use super::Document;

/// The text of a list marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerText {
    pub text: String,
    /// Whether the text ends where the content of the item begins. After others
    /// comes the usual gap.
    pub exact: bool,
}

/// What one counter style says, after `extends` is resolved.
#[derive(Clone)]
struct Style<'a> {
    algorithm: Algorithm<'a>,
    negative: [Cow<'a, str>; 2],
    prefix: Cow<'a, str>,
    suffix: Cow<'a, str>,
    /// `None` is `auto`.
    ranges: Option<Vec<[i64; 2]>>,
    pad: (usize, Cow<'a, str>),
    fallback: Option<Cow<'a, str>>,
}

type Texts<'a> = Vec<Cow<'a, str>>;

#[derive(Clone)]
enum Algorithm<'a> {
    Cyclic(Texts<'a>),
    Fixed(i64, Texts<'a>),
    Symbolic(Texts<'a>),
    Alphabetic(Texts<'a>),
    Numeric(Texts<'a>),
    Additive(Vec<(i64, Cow<'a, str>)>),
    Cjk(&'static Cjk),
    Ethiopic,
}

/// The longhand numbers of Chinese, Japanese and Korean.
#[derive(Debug)]
struct Cjk {
    name: &'static str,
    language: Language,
    /// Leaves out a one before ten, and some languages before more.
    informal: bool,
    digits: [&'static str; 10],
    /// Ten, a hundred, a thousand, ten thousand and a hundred million.
    units: [&'static str; 5],
    negative: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Language {
    Chinese,
    Japanese,
    Korean,
}

impl Cjk {
    fn write(&self, value: i64) -> String {
        if value == 0 {
            return self.digits[0].into();
        }
        let mut text = String::new();
        let mut zeros = false;
        for group in (0..3).rev() {
            let four = value / 10_000_i64.pow(group) % 10_000;
            let omit = self.informal
                && match self.language {
                    Language::Chinese => text.is_empty() && (10..20).contains(&four),
                    Language::Japanese | Language::Korean => true,
                };
            if self.language == Language::Korean && four > 0 && !text.is_empty() {
                text.push(' ');
            }
            for place in (0..4).rev() {
                let digit = (four / 10_i64.pow(place) % 10) as usize;
                if digit == 0 {
                    zeros = !text.is_empty();
                    continue;
                }
                if std::mem::take(&mut zeros) && self.language == Language::Chinese {
                    text += self.digits[0];
                }
                // A lone one stands before ten thousand only where all are written.
                let lone =
                    place == 0 && group > 0 && four == 1 && self.language == Language::Korean;
                if !(digit == 1 && omit && (place > 0 || lone)) {
                    text += self.digits[digit];
                }
                if place > 0 {
                    text += self.units[place as usize - 1];
                }
            }
            if four > 0 && group > 0 {
                text += self.units[2 + group as usize];
            }
        }
        text
    }
}

/// <https://drafts.csswg.org/css-counter-styles-3/#ethiopic-numeric-counter-style>
fn ethiopic(value: i64) -> String {
    const ONES: [&str; 10] = ["", "፩", "፪", "፫", "፬", "፭", "፮", "፯", "፰", "፱"];
    const TENS: [&str; 10] = ["", "፲", "፳", "፴", "፵", "፶", "፷", "፸", "፹", "፺"];
    if value == 1 {
        return ONES[1].into();
    }
    let mut groups = Vec::new();
    let mut rest = value;
    while rest > 0 {
        groups.push((rest % 100) as usize);
        rest /= 100;
    }
    let mut text = String::new();
    for (index, &group) in groups.iter().enumerate().rev() {
        let odd = index % 2 == 1;
        if !(group == 1 && (odd || index + 1 == groups.len())) {
            text += TENS[group / 10];
            text += ONES[group % 10];
        }
        if odd && group != 0 {
            text += "፻";
        } else if !odd && index > 0 {
            text += "፼";
        }
    }
    text
}

impl<'a> Style<'a> {
    fn new(algorithm: Algorithm<'a>, suffix: &'a str) -> Self {
        Self {
            algorithm,
            negative: ["-".into(), "".into()],
            prefix: "".into(),
            suffix: suffix.into(),
            ranges: None,
            pad: (0, "".into()),
            fallback: None,
        }
    }

    fn holds(&self, value: i64) -> bool {
        match &self.ranges {
            Some(ranges) => ranges
                .iter()
                .any(|&[start, end]| (start..=end).contains(&value)),
            None => match self.algorithm {
                Algorithm::Cyclic(_) | Algorithm::Numeric(_) | Algorithm::Fixed(..) => true,
                Algorithm::Symbolic(_) | Algorithm::Alphabetic(_) => value >= 1,
                Algorithm::Additive(_) => value >= 0,
                Algorithm::Ethiopic => value >= 1,
                Algorithm::Cjk(_) => true,
            },
        }
    }

    /// The representation of a number, without the prefix and the suffix.
    fn write(&self, value: i64) -> Option<String> {
        if !self.holds(value) {
            return None;
        }
        let signed =
            value < 0 && !matches!(self.algorithm, Algorithm::Cyclic(_) | Algorithm::Fixed(..));
        let digits = self.algorithm.write(if signed { -value } else { value })?;
        let [before, after] = if signed {
            self.negative.each_ref().map(|sign| &**sign)
        } else {
            ["", ""]
        };
        let (least, padding) = &self.pad;
        let length = [before, &digits, after]
            .iter()
            .map(|text| text.chars().count())
            .sum();
        let padding = padding.repeat(least.saturating_sub(length));
        Some([before, &padding, &digits, after].concat())
    }
}

/// How long a representation can get before the fallback takes over.
const LONGEST: usize = 120;

impl Algorithm<'_> {
    fn write(&self, value: i64) -> Option<String> {
        let index = |list: &Texts<'_>, at: i64| {
            let at = usize::try_from(at).ok()?;
            Some(list.get(at)?.to_string())
        };
        match self {
            Self::Cyclic(list) => index(list, (value - 1).rem_euclid(list.len() as i64)),
            Self::Fixed(first, list) => index(list, value - first),
            Self::Cjk(cjk) => Some(cjk.write(value)),
            Self::Ethiopic => Some(ethiopic(value)),
            // Neither has a way to write zero.
            Self::Symbolic(_) | Self::Alphabetic(_) if value == 0 => None,
            Self::Symbolic(list) => {
                let length = list.len() as i64;
                let times = usize::try_from((value + length - 1) / length).ok()?;
                let symbol = index(list, (value - 1).rem_euclid(length))?;
                (times <= LONGEST).then(|| symbol.repeat(times))
            }
            Self::Alphabetic(list) | Self::Numeric(list) => {
                let letters = matches!(self, Self::Alphabetic(_));
                let base = list.len() as i64;
                let mut rest = value;
                let mut digits = Vec::new();
                while rest != 0 || digits.is_empty() && !letters {
                    rest -= i64::from(letters);
                    digits.push(&*list[(rest % base) as usize]);
                    rest /= base;
                }
                digits.reverse();
                Some(digits.concat())
            }
            Self::Additive(list) => {
                if value == 0 {
                    let zero = list.iter().find(|(weight, _)| *weight == 0)?;
                    return Some(zero.1.to_string());
                }
                let mut rest = value;
                let mut text = String::new();
                for (weight, symbol) in list.iter().filter(|(weight, _)| *weight > 0) {
                    let times = usize::try_from(rest / weight).ok()?;
                    if times > LONGEST {
                        return None;
                    }
                    text.push_str(&symbol.repeat(times));
                    rest %= weight;
                }
                (rest == 0).then_some(text)
            }
        }
    }
}

/// The bodies of the styles that CSS defines, as their digits or letters.
const NUMERIC: &[(&str, &str)] = &[
    ("arabic-indic", "٠١٢٣٤٥٦٧٨٩"),
    ("bengali", "০১২৩৪৫৬৭৮৯"),
    ("cambodian", "០១២៣៤៥៦៧៨៩"),
    ("khmer", "០១២៣៤៥៦៧៨៩"),
    ("cjk-decimal", "〇一二三四五六七八九"),
    ("devanagari", "०१२३४५६७८९"),
    ("gujarati", "૦૧૨૩૪૫૬૭૮૯"),
    ("gurmukhi", "੦੧੨੩੪੫੬੭੮੯"),
    ("kannada", "೦೧೨೩೪೫೬೭೮೯"),
    ("lao", "໐໑໒໓໔໕໖໗໘໙"),
    ("malayalam", "൦൧൨൩൪൫൬൭൮൯"),
    ("mongolian", "᠐᠑᠒᠓᠔᠕᠖᠗᠘᠙"),
    ("myanmar", "၀၁၂၃၄၅၆၇၈၉"),
    ("oriya", "୦୧୨୩୪୫୬୭୮୯"),
    ("persian", "۰۱۲۳۴۵۶۷۸۹"),
    ("tamil", "௦௧௨௩௪௫௬௭௮௯"),
    ("telugu", "౦౧౨౩౪౫౬౭౮౯"),
    ("thai", "๐๑๒๓๔๕๖๗๘๙"),
    ("tibetan", "༠༡༢༣༤༥༦༧༨༩"),
];

const ALPHABETIC: &[(&str, &str)] = &[
    ("lower-alpha", "abcdefghijklmnopqrstuvwxyz"),
    ("lower-latin", "abcdefghijklmnopqrstuvwxyz"),
    ("upper-alpha", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
    ("upper-latin", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
    ("lower-greek", "αβγδεζηθικλμνξοπρστυφχψω"),
    (
        "hiragana",
        "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわゐゑをん",
    ),
    (
        "hiragana-iroha",
        "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす",
    ),
    (
        "katakana",
        "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヰヱヲン",
    ),
    (
        "katakana-iroha",
        "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス",
    ),
];

const FIXED: &[(&str, &str)] = &[
    ("cjk-earthly-branch", "子丑寅卯辰巳午未申酉戌亥"),
    ("cjk-heavenly-stem", "甲乙丙丁戊己庚辛壬癸"),
];

/// What each symbol of an additive style counts for.
type Weights = &'static [(i64, &'static str)];

/// Each with its largest number and the symbols of its weights from there on.
const ADDITIVE: &[(&str, i64, Weights)] = &[
    ("lower-roman", 3999, &ROMAN_LOWER),
    ("upper-roman", 3999, &ROMAN_UPPER),
    ("armenian", 9999, &ARMENIAN_UPPER),
    ("upper-armenian", 9999, &ARMENIAN_UPPER),
    ("lower-armenian", 9999, &ARMENIAN_LOWER),
    ("georgian", 19999, &GEORGIAN),
    ("hebrew", 10999, &HEBREW),
];

const ROMAN_LOWER: [(i64, &str); 13] = [
    (1000, "m"),
    (900, "cm"),
    (500, "d"),
    (400, "cd"),
    (100, "c"),
    (90, "xc"),
    (50, "l"),
    (40, "xl"),
    (10, "x"),
    (9, "ix"),
    (5, "v"),
    (4, "iv"),
    (1, "i"),
];
const ROMAN_UPPER: [(i64, &str); 13] = [
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
];
const ARMENIAN_UPPER: [(i64, &str); 36] = [
    (9000, "Ք"),
    (8000, "Փ"),
    (7000, "Ւ"),
    (6000, "Ց"),
    (5000, "Ր"),
    (4000, "Տ"),
    (3000, "Վ"),
    (2000, "Ս"),
    (1000, "Ռ"),
    (900, "Ջ"),
    (800, "Պ"),
    (700, "Չ"),
    (600, "Ո"),
    (500, "Շ"),
    (400, "Ն"),
    (300, "Յ"),
    (200, "Մ"),
    (100, "Ճ"),
    (90, "Ղ"),
    (80, "Ձ"),
    (70, "Հ"),
    (60, "Կ"),
    (50, "Ծ"),
    (40, "Խ"),
    (30, "Լ"),
    (20, "Ի"),
    (10, "Ժ"),
    (9, "Թ"),
    (8, "Ը"),
    (7, "Է"),
    (6, "Զ"),
    (5, "Ե"),
    (4, "Դ"),
    (3, "Գ"),
    (2, "Բ"),
    (1, "Ա"),
];
const ARMENIAN_LOWER: [(i64, &str); 36] = [
    (9000, "ք"),
    (8000, "փ"),
    (7000, "ւ"),
    (6000, "ց"),
    (5000, "ր"),
    (4000, "տ"),
    (3000, "վ"),
    (2000, "ս"),
    (1000, "ռ"),
    (900, "ջ"),
    (800, "պ"),
    (700, "չ"),
    (600, "ո"),
    (500, "շ"),
    (400, "ն"),
    (300, "յ"),
    (200, "մ"),
    (100, "ճ"),
    (90, "ղ"),
    (80, "ձ"),
    (70, "հ"),
    (60, "կ"),
    (50, "ծ"),
    (40, "խ"),
    (30, "լ"),
    (20, "ի"),
    (10, "ժ"),
    (9, "թ"),
    (8, "ը"),
    (7, "է"),
    (6, "զ"),
    (5, "ե"),
    (4, "դ"),
    (3, "գ"),
    (2, "բ"),
    (1, "ա"),
];
const GEORGIAN: [(i64, &str); 37] = [
    (10000, "ჵ"),
    (9000, "ჰ"),
    (8000, "ჯ"),
    (7000, "ჴ"),
    (6000, "ხ"),
    (5000, "ჭ"),
    (4000, "წ"),
    (3000, "ძ"),
    (2000, "ც"),
    (1000, "ჩ"),
    (900, "შ"),
    (800, "ყ"),
    (700, "ღ"),
    (600, "ქ"),
    (500, "ფ"),
    (400, "ჳ"),
    (300, "ტ"),
    (200, "ს"),
    (100, "რ"),
    (90, "ჟ"),
    (80, "პ"),
    (70, "ო"),
    (60, "ჲ"),
    (50, "ნ"),
    (40, "მ"),
    (30, "ლ"),
    (20, "კ"),
    (10, "ი"),
    (9, "თ"),
    (8, "ჱ"),
    (7, "ზ"),
    (6, "ვ"),
    (5, "ე"),
    (4, "დ"),
    (3, "გ"),
    (2, "ბ"),
    (1, "ა"),
];
const HEBREW: [(i64, &str); 37] = [
    (10000, "י׳"),
    (9000, "ט׳"),
    (8000, "ח׳"),
    (7000, "ז׳"),
    (6000, "ו׳"),
    (5000, "ה׳"),
    (4000, "ד׳"),
    (3000, "ג׳"),
    (2000, "ב׳"),
    (1000, "א׳"),
    (400, "ת"),
    (300, "ש"),
    (200, "ר"),
    (100, "ק"),
    (90, "צ"),
    (80, "פ"),
    (70, "ע"),
    (60, "ס"),
    (50, "נ"),
    (40, "מ"),
    (30, "ל"),
    (20, "כ"),
    (19, "יט"),
    (18, "יח"),
    (17, "יז"),
    (16, "טז"),
    (15, "טו"),
    (10, "י"),
    (9, "ט"),
    (8, "ח"),
    (7, "ז"),
    (6, "ו"),
    (5, "ה"),
    (4, "ד"),
    (3, "ג"),
    (2, "ב"),
    (1, "א"),
];

const CJK: &[Cjk] = &[
    Cjk {
        name: "simp-chinese-informal",
        language: Language::Chinese,
        informal: true,
        digits: ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
        units: ["十", "百", "千", "万", "亿"],
        negative: "负",
    },
    Cjk {
        name: "simp-chinese-formal",
        language: Language::Chinese,
        informal: false,
        digits: ["零", "壹", "贰", "叁", "肆", "伍", "陆", "柒", "捌", "玖"],
        units: ["拾", "佰", "仟", "万", "亿"],
        negative: "负",
    },
    Cjk {
        name: "trad-chinese-informal",
        language: Language::Chinese,
        informal: true,
        digits: ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
        units: ["十", "百", "千", "萬", "億"],
        negative: "負",
    },
    Cjk {
        name: "trad-chinese-formal",
        language: Language::Chinese,
        informal: false,
        digits: ["零", "壹", "貳", "參", "肆", "伍", "陸", "柒", "捌", "玖"],
        units: ["拾", "佰", "仟", "萬", "億"],
        negative: "負",
    },
    Cjk {
        name: "japanese-informal",
        language: Language::Japanese,
        informal: true,
        digits: ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
        units: ["十", "百", "千", "万", "億"],
        negative: "マイナス",
    },
    Cjk {
        name: "japanese-formal",
        language: Language::Japanese,
        informal: false,
        digits: ["零", "壱", "弐", "参", "四", "伍", "六", "七", "八", "九"],
        units: ["拾", "百", "阡", "万", "億"],
        negative: "マイナス",
    },
    Cjk {
        name: "korean-hangul-formal",
        language: Language::Korean,
        informal: false,
        digits: ["영", "일", "이", "삼", "사", "오", "육", "칠", "팔", "구"],
        units: ["십", "백", "천", "만", "억"],
        negative: "마이너스 ",
    },
    Cjk {
        name: "korean-hanja-informal",
        language: Language::Korean,
        informal: true,
        digits: ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"],
        units: ["十", "百", "千", "萬", "億"],
        negative: "마이너스 ",
    },
    Cjk {
        name: "korean-hanja-formal",
        language: Language::Korean,
        informal: false,
        digits: ["零", "壹", "貳", "參", "四", "五", "六", "七", "八", "九"],
        units: ["拾", "百", "仟", "萬", "億"],
        negative: "마이너스 ",
    },
];

/// A style that CSS defines. The names it does not define mean `decimal`.
fn defined(name: &str) -> Style<'static> {
    let letters = |text: &'static str| {
        text.char_indices()
            .map(|(at, letter)| Cow::Borrowed(&text[at..at + letter.len_utf8()]))
            .collect::<Vec<_>>()
    };
    let find = |table: &[(&str, &'static str)]| {
        let (_, text) = table.iter().find(|(known, _)| *known == name)?;
        Some(letters(text))
    };
    let japanese = name.starts_with("cjk-") || name.contains("gana") || name.contains("kana");
    let suffix = if japanese { "、" } else { ". " };
    if let Some(digits) = find(NUMERIC) {
        let mut style = Style::new(Algorithm::Numeric(digits), suffix);
        if name == "cjk-decimal" {
            style.ranges = Some(vec![[0, i64::MAX]]);
        }
        return style;
    }
    let long = match name {
        "cjk-ideographic" => "trad-chinese-informal",
        name => name,
    };
    if let Some(cjk) = CJK.iter().find(|cjk| cjk.name == long) {
        let suffix = match cjk.language {
            Language::Korean => ", ",
            _ => "、",
        };
        let mut style = Style::new(Algorithm::Cjk(cjk), suffix);
        style.negative[0] = cjk.negative.into();
        if cjk.language == Language::Japanese {
            style.ranges = Some(vec![[-9999, 9999]]);
        }
        style.fallback = Some("cjk-decimal".into());
        return style;
    }
    if name == "ethiopic-numeric" {
        return Style::new(Algorithm::Ethiopic, "/ ");
    }
    if let Some(letters) = find(ALPHABETIC) {
        return Style::new(Algorithm::Alphabetic(letters), suffix);
    }
    if let Some(letters) = find(FIXED) {
        let mut style = Style::new(Algorithm::Fixed(1, letters), suffix);
        style.fallback = Some("cjk-decimal".into());
        return style;
    }
    if let Some((_, most, symbols)) = ADDITIVE.iter().find(|(known, ..)| *known == name) {
        let symbols = symbols.iter().map(|&(weight, text)| (weight, text.into()));
        let mut style = Style::new(Algorithm::Additive(symbols.collect()), suffix);
        style.ranges = Some(vec![[1, *most]]);
        if name == "hebrew"
            && let Algorithm::Additive(symbols) = &mut style.algorithm
        {
            symbols.push((0, "אפס".into()));
            style.ranges = Some(vec![[0, *most]]);
        }
        return style;
    }
    let bullet = match name {
        "disc" => Some("•"),
        "circle" => Some("◦"),
        "square" => Some("▪"),
        "disclosure-open" => Some("▾"),
        "disclosure-closed" => Some("▸"),
        _ => None,
    };
    if let Some(bullet) = bullet {
        return Style::new(Algorithm::Cyclic(vec![bullet.into()]), " ");
    }
    let mut style = Style::new(Algorithm::Numeric(letters("0123456789")), ". ");
    if name == "decimal-leading-zero" {
        style.pad = (2, "0".into());
    }
    style
}

fn text(symbol: &Symbol) -> Cow<'_, str> {
    match symbol {
        Symbol::String(text) => Cow::Borrowed(text),
        Symbol::Ident(name) => Cow::Owned(name.0.to_string()),
    }
}

fn texts(symbols: &Symbols) -> Texts<'_> {
    symbols.0.iter().map(text).collect()
}

/// The parser takes only numbers that it can work out.
fn number(value: &Integer) -> i64 {
    value.get().map_or(0, i64::from)
}

fn bound(bound: &CounterBound, infinite: i64) -> i64 {
    match bound {
        CounterBound::Integer(value) => number(value),
        CounterBound::Infinite => infinite,
    }
}

/// How many styles `extends` and `fallback` lead through at most, in case they
/// go in a circle.
const DEEPEST: usize = 32;

/// The styles in effect for one element.
struct Styles<'a> {
    find: &'a dyn Fn(&str) -> Option<&'a CounterStyleRule>,
}

impl<'a> Styles<'a> {
    fn style(&self, name: &str, depth: usize) -> Style<'a> {
        match (self.find)(name) {
            Some(rule) if depth < DEEPEST => self.read_rule(rule, depth),
            _ => defined(name),
        }
    }

    fn read_rule(&self, rule: &'a CounterStyleRule, depth: usize) -> Style<'a> {
        let set = rule.descriptors();
        let symbols = || set.symbols.as_ref().map(texts).unwrap_or_default();
        let algorithm = match rule.resolved_system() {
            System::Cyclic => Algorithm::Cyclic(symbols()),
            System::Numeric => Algorithm::Numeric(symbols()),
            System::Alphabetic => Algorithm::Alphabetic(symbols()),
            System::Symbolic => Algorithm::Symbolic(symbols()),
            System::Fixed { first_symbol_value } => {
                let first = first_symbol_value.as_ref().map_or(1, number);
                Algorithm::Fixed(first, symbols())
            }
            System::Additive => {
                let list = set.additive_symbols.iter().flat_map(|list| list.0.iter());
                Algorithm::Additive(
                    list.map(|tuple| (number(&tuple.weight), text(&tuple.symbol)))
                        .collect(),
                )
            }
            System::Extends(other) => {
                // Those that extend each other in a circle all extend `decimal`.
                let mut style = if self.is_in_circle(rule) {
                    defined("decimal")
                } else {
                    self.style(&other.0, depth + 1)
                };
                self.override_with(&mut style, rule);
                return style;
            }
        };
        let mut style = Style::new(algorithm, ". ");
        self.override_with(&mut style, rule);
        style
    }

    fn is_in_circle(&self, rule: &CounterStyleRule) -> bool {
        let mut next = Some(rule);
        for _ in 0..DEEPEST {
            let Some(System::Extends(other)) = next.map(CounterStyleRule::resolved_system) else {
                return false;
            };
            if other.0 == rule.name().0 {
                return true;
            }
            next = (self.find)(&other.0);
        }
        false
    }

    fn override_with(&self, style: &mut Style<'a>, rule: &'a CounterStyleRule) {
        let set = rule.descriptors();
        if let Some(negative) = &set.negative {
            let after = negative.1.as_ref().map(text).unwrap_or_default();
            style.negative = [text(&negative.0), after];
        }
        if let Some(prefix) = &set.prefix {
            style.prefix = text(prefix);
        }
        if let Some(suffix) = &set.suffix {
            style.suffix = text(suffix);
        }
        if let Some(ranges) = &set.range {
            let range =
                |range: &CounterRange| [bound(&range.start, i64::MIN), bound(&range.end, i64::MAX)];
            style.ranges = (!ranges.0.is_empty()).then(|| ranges.0.iter().map(range).collect());
        }
        if let Some(pad) = &set.pad {
            style.pad = (number(&pad.0).try_into().unwrap_or(0), text(&pad.1));
        }
        if let Some(fallback) = &set.fallback {
            style.fallback = Some(Cow::Owned(fallback.0.0.to_string()));
        }
    }

    fn marker(&self, style: &Style<'_>, value: i64) -> MarkerText {
        let mut written = style.write(value);
        let mut fallback = style.fallback.clone();
        for _ in 0..DEEPEST {
            if written.is_some() {
                break;
            }
            let next = self.style(fallback.as_deref().unwrap_or("decimal"), 0);
            written = next.write(value);
            fallback = next.fallback.map(|name| Cow::Owned(name.into_owned()));
        }
        let written = written.unwrap_or_else(|| value.to_string());
        let usual = style
            .suffix
            .strip_suffix(' ')
            .filter(|_| style.suffix == ". ");
        MarkerText {
            text: [&*style.prefix, &written, usual.unwrap_or(&style.suffix)]
                .concat()
                // The spaces of a marker keep their width.
                .replace(' ', "\u{a0}"),
            exact: usual.is_none(),
        }
    }
}

/// The `@counter-style` rules of the document's own style sheets.
pub(crate) type Rules = Vec<(Atom, Arc<Locked<CounterStyleRule>>)>;

impl Document {
    /// The text of a marker with a counter style that is not a bullet or a
    /// string.
    pub fn counter_text(&self, owner: NodeId, style: &CounterStyle, value: i32) -> MarkerText {
        let guard = self.style_lock.read();
        let find = |name: &str| {
            let name = Atom::from(name);
            let mut scope = self.containing_shadow_root(owner);
            while let Some(root) = scope {
                let data = self.shadow_styles(root);
                if let Some(rule) = data.and_then(|data| data.counter_styles().get(&name)) {
                    return Some(rule.read_with(&guard));
                }
                scope = self
                    .shadow_host(root)
                    .and_then(|host| self.containing_shadow_root(host));
            }
            let mut rules = self.counter_styles.iter().rev();
            let (_, rule) = rules.find(|(known, _)| *known == name)?;
            Some(rule.read_with(&guard))
        };
        let styles = Styles { find: &find };
        let style = match style {
            CounterStyle::Name(name) => styles.style(&name.0, 0),
            CounterStyle::Symbols { ty, symbols } => {
                let symbols = texts(symbols);
                let algorithm = match ty {
                    SymbolsType::Cyclic => Algorithm::Cyclic(symbols),
                    SymbolsType::Numeric => Algorithm::Numeric(symbols),
                    SymbolsType::Alphabetic => Algorithm::Alphabetic(symbols),
                    SymbolsType::Symbolic => Algorithm::Symbolic(symbols),
                    SymbolsType::Fixed => Algorithm::Fixed(1, symbols),
                };
                Style::new(algorithm, " ")
            }
            CounterStyle::None | CounterStyle::String(_) => defined("decimal"),
        };
        styles.marker(&style, value.into())
    }

    /// Takes the counter styles of the document's style sheets. When they or
    /// those of a shadow tree are others than before, the markers that count
    /// are made again.
    pub fn note_counter_styles(&mut self, stylist: &Stylist) {
        let rules: Rules = stylist
            .iter_extra_data_origins()
            .flat_map(|(data, _)| data.counter_styles.iter())
            .filter_map(|(name, rules)| Some((name.clone(), rules.last()?.0.clone())))
            .collect();
        let shadows: Rules = self
            .shadow_styles
            .values()
            .flat_map(|data| data.counter_styles().iter())
            .filter_map(|(name, rules)| Some((name.clone(), rules.last()?.0.clone())))
            .collect();
        let same = |a: &Rules, b: &Rules| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(&a.1, &b.1))
        };
        if same(&rules, &self.counter_styles) && same(&shadows, &self.shadow_counter_styles) {
            return;
        }
        self.counter_styles = rules;
        self.shadow_counter_styles = shadows;
        let counting: Vec<_> = self
            .slots
            .values()
            .filter_map(|slot| match slot {
                super::Slot::Live(node) => Some(node),
                _ => None,
            })
            .filter(|node| node.has_data.get())
            .filter(|node| {
                let style = node.style.borrow();
                style.styles.get_primary().is_some_and(|css| {
                    css.get_display().is_list_item()
                        && matches!(css.get_list_style_type().0, CounterStyle::Name(_))
                })
            })
            .map(|node| node.id)
            .collect();
        if let Some(tracking) = &mut self.accessibility {
            tracking.changes.restyled.extend(&counting);
        }
        self.layout_changes.styles.extend(counting);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_that_css_defines_write_their_numbers() {
        let write = |name: &str, value| defined(name).write(value);
        for (name, value, text) in [
            ("decimal", 0, "0"),
            ("decimal", -12, "-12"),
            ("decimal-leading-zero", 7, "07"),
            ("decimal-leading-zero", -7, "-7"),
            ("lower-alpha", 1, "a"),
            ("lower-alpha", 27, "aa"),
            ("upper-latin", 703, "AAA"),
            ("lower-roman", 1994, "mcmxciv"),
            ("hebrew", 115, "קטו"),
            ("armenian", 1984, "ՌՋՁԴ"),
            ("cjk-heavenly-stem", 10, "癸"),
            ("thai", 10, "๑๐"),
            ("hebrew", 0, "אפס"),
            ("simp-chinese-informal", 11, "十一"),
            ("simp-chinese-informal", 100_100, "十万零一百"),
            ("trad-chinese-formal", 1010, "壹仟零壹拾"),
            ("japanese-informal", 1111, "千百十一"),
            ("japanese-formal", -11, "マイナス壱拾壱"),
            ("korean-hangul-formal", 10_001, "일만 일"),
            ("korean-hanja-informal", 780_100_000, "七億 八千十萬"),
            ("ethiopic-numeric", 1010, "፲፻፲"),
            ("ethiopic-numeric", 780_100_000, "፯፼፹፻፲፼"),
        ] {
            assert_eq!(write(name, value).as_deref(), Some(text), "{name} {value}");
        }
        for (name, value) in [
            ("lower-alpha", 0),
            ("lower-roman", 4000),
            ("cjk-heavenly-stem", 11),
        ] {
            assert_eq!(write(name, value), None, "{name} {value}");
        }
        for (name, letters) in NUMERIC {
            assert_eq!(letters.chars().count(), 10, "{name}");
        }
    }
}
