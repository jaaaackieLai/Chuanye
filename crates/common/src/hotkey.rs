//! 語音聽寫的快捷鍵。數值的格式和 `HKM_GETHOTKEY` 相同：低位元組是虛擬鍵碼，高位元組是 `HOTKEYF_*`。
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey(u16);

const SHIFT: u8 = 1;
const CTRL: u8 = 2;
const ALT: u8 = 4;
/// 方向鍵這類延伸鍵。快捷鍵欄位用它分辨數字鍵盤上的同一個鍵
const EXT: u8 = 8;
const MODIFIERS: [(u8, &str); 3] = [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift")];

/// 字母、數字和 F1～F24 以外的鍵：虛擬鍵碼、名稱
const NAMED: [(u8, &str); 23] = [
    (0x20, "空白鍵"), (0x09, "Tab"), (0x21, "PgUp"), (0x22, "PgDn"), (0x23, "End"), (0x24, "Home"), (0x25, "←"), (0x26, "↑"),
    (0x27, "→"), (0x28, "↓"), (0x2D, "Insert"), (0x2E, "Delete"), (0xBA, ";"), (0xBB, "="), (0xBC, ","), (0xBD, "-"),
    (0xBE, "."), (0xBF, "/"), (0xC0, "`"), (0xDB, "["), (0xDC, "\\"), (0xDD, "]"), (0xDE, "'"),
];

impl Hotkey {
    /// 只接受含有 Ctrl 或 Alt 的組合，或單獨的 F1～F24；其他組合會讓使用者不能正常打字
    pub fn from_value(value: i32) -> Option<Hotkey> {
        let key = Hotkey(u16::try_from(value).ok()?);
        let (vk, mods) = (key.vk(), key.mods());
        let usable = match vk {
            0..0x08 | 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5 | 0xFF => false,   // 沒有按鍵、滑鼠鍵、單獨的修飾鍵
            0x1B => false,                                   // Esc 是取消聽寫
            _ => mods <= SHIFT | CTRL | ALT | EXT,
        };
        let safe = mods & (CTRL | ALT) != 0 || mods == 0 && (0x70..=0x87).contains(&vk);
        (usable && safe).then_some(key)
    }

    pub fn value(self) -> u16 {
        self.0
    }

    /// 任何組合的名稱，不能用的也可以。設定視窗顯示使用者剛按下的按鍵
    pub fn describe(value: u16) -> String {
        Hotkey(value).to_string()
    }

    /// 虛擬鍵碼
    pub fn vk(self) -> u8 {
        self.0 as u8
    }

    fn mods(self) -> u8 {
        (self.0 >> 8) as u8
    }

    pub fn ctrl(self) -> bool {
        self.mods() & CTRL != 0
    }

    pub fn alt(self) -> bool {
        self.mods() & ALT != 0
    }

    pub fn shift(self) -> bool {
        self.mods() & SHIFT != 0
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        Hotkey(CTRL as u16 * 256 + 0x20)                    // Ctrl + 空白鍵
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (_, name) in MODIFIERS.iter().filter(|(bit, _)| self.mods() & bit != 0) {
            write!(f, "{name} + ")?;
        }
        match self.vk() {
            c @ (b'0'..=b'9' | b'A'..=b'Z') => write!(f, "{}", c as char),
            n @ 0x70..=0x87 => write!(f, "F{}", n - 0x6F),
            vk => match NAMED.iter().find(|k| k.0 == vk) {
                Some((_, name)) => f.write_str(name),
                None => write!(f, "按鍵 {vk}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_ctrl_space() {
        assert_eq!(Hotkey::default().value(), 0x0220);
        assert_eq!(Hotkey::from_value(0x0220), Some(Hotkey::default()));
        assert_eq!(Hotkey::default().to_string(), "Ctrl + 空白鍵");
    }

    #[test]
    fn names_of_usable_combinations() {
        for (value, text) in [(0x065A, "Ctrl + Alt + Z"), (0x0078, "F9"), (0x0087, "F24"), (0x0231, "Ctrl + 1"), (0x0770, "Ctrl + Alt + Shift + F1"), (0x0420, "Alt + 空白鍵"), (0x0A25, "Ctrl + ←"), (0x02C0, "Ctrl + `")] {
            assert_eq!(Hotkey::from_value(value).map(|k| k.to_string()).as_deref(), Some(text));
        }
    }

    /// 單獨的字母、只加 Shift 的字母會讓使用者不能打字；Esc 是取消
    #[test]
    fn dangerous_combinations_are_rejected() {
        for value in [0, 0x005A, 0x015A, 0x000D, 0x0170, 0x0200, 0x0211, 0x0412, 0x025B, 0x061B, 0x1041, 0x1_065A, -1] {
            assert_eq!(Hotkey::from_value(value), None, "{value:#x}");
        }
    }
}
