//! 注音音節：編碼、組字（大千鍵盤）。編碼必須與 scripts/bpmf.py 一致。
pub type Syl = u16;

const INITIALS: u16 = 22;
const MEDIALS: u16 = 4;
const FINALS: u16 = 14;

/// 聲母 0..21、介音 21..24、韻母 24..37；順序與 KEYS 相同
const SYMBOLS: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄧㄨㄩㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ";
const KEYS: &str = "1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-";
const TONE_KEYS: &str = " 6347";
const TONE_MARKS: &str = "ˊˇˋ˙"; // 二聲起；一聲不加符號

fn mark_of(tone: u8) -> Option<char> {
    TONE_MARKS.chars().nth(tone.checked_sub(1)? as usize)
}

/// 0 = 沒有；其餘為該類符號的序號 + 1
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Composer {
    initial: u16,
    medial: u16,
    rime: u16,
}

/// c 在 s 中是第幾個字
fn position(s: &str, c: char) -> Option<usize> {
    s.chars().position(|x| x == c)
}

impl Composer {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// 此鍵是否為注音符號鍵（不含聲調）
    pub fn is_phone(c: char) -> bool {
        position(KEYS, c).is_some()
    }

    /// 0..=4（空白為一聲 = 0）；非聲調鍵為 None
    pub fn tone(c: char) -> Option<u8> {
        position(TONE_KEYS, c).map(|t| t as u8)
    }

    /// 聲調鍵的符號；一聲沒有符號
    pub fn tone_mark(c: char) -> Option<char> {
        mark_of(Self::tone(c)?)
    }

    /// 打出一個音節的按鍵；沒有聲調符號時，最後用空白鍵打一聲
    pub fn keys(reading: &str) -> String {
        let tone = |c| TONE_KEYS.chars().nth(position(TONE_MARKS, c)? + 1);
        let mut keys: String = reading.chars().filter_map(|c| position(SYMBOLS, c).and_then(|k| KEYS.chars().nth(k)).or_else(|| tone(c))).collect();
        if !reading.ends_with(|c| TONE_MARKS.contains(c)) {
            keys.push(' ');
        }
        keys
    }

    /// k 為 SYMBOLS 內的序號；同類符號會覆蓋
    fn put_symbol(&mut self, k: usize) {
        let k = k as u16;
        match k {
            0..21 => self.initial = k + 1,
            21..24 => self.medial = k - 20,
            _ => self.rime = k - 23,
        }
    }

    /// 放入一個符號，同類符號會覆蓋；不是注音鍵時回傳 false
    pub fn put(&mut self, c: char) -> bool {
        let key = position(KEYS, c);
        if let Some(k) = key {
            self.put_symbol(k);
        }
        key.is_some()
    }

    pub fn backspace(&mut self) {
        if self.rime != 0 {
            self.rime = 0;
        } else if self.medial != 0 {
            self.medial = 0;
        } else {
            self.initial = 0;
        }
    }

    /// 所有可能的編碼，包含不存在的音
    pub fn all() -> impl Iterator<Item = Syl> {
        1..INITIALS * MEDIALS * FINALS * (TONE_KEYS.len() as u16)
    }

    pub fn get(&self, tone: u8) -> Syl {
        self.initial + INITIALS * (self.medial + MEDIALS * (self.rime + FINALS * tone as u16))
    }

    pub fn text(&self) -> String {
        Self::to_text(self.get(0))
    }

    pub fn to_text(s: Syl) -> String {
        let initial = s % INITIALS;
        let medial = s / INITIALS % MEDIALS;
        let rime = s / (INITIALS * MEDIALS) % FINALS;
        let tone = s / (INITIALS * MEDIALS * FINALS);
        let symbol = |present: u16, i: u16| (present != 0).then(|| SYMBOLS.chars().nth(i as usize)).flatten();
        let mark = mark_of(tone as u8);
        [symbol(initial, initial.wrapping_sub(1)), symbol(medial, 20 + medial), symbol(rime, 23 + rime), mark]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn parse(s: &str) -> Option<Syl> {
        let mut parts = Self::default();
        let mut tone = 0;
        for c in s.chars() {
            if let Some(k) = position(SYMBOLS, c) {
                parts.put_symbol(k);
            } else {
                tone = position(TONE_MARKS, c)? as u8 + 1;
            }
        }
        (!parts.is_empty()).then(|| parts.get(tone))
    }
}
