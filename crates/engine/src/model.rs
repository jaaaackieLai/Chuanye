//! 唯讀語言模型（memory-mapped，各行程共用實體頁面）。格式見 scripts/03_build_model.py。
use crate::bpmf::Syl;
use std::{fs::File, fs::OpenOptions, ops::Range, os::windows::prelude::*, path::Path};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ},
    System::Memory::{CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile},
};
use windows::core::PCWSTR;

const MAGIC: u32 = 0x315A_4431;
const VERSION: u32 = 3;
/// 量化的 -log P：1/2048 nat
const UNIT: f32 = -1.0 / 2048.0;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub word: u32,
    pub emis: f32,
}

pub fn hash_syllables(s: &[Syl]) -> u64 {
    let mut h = s.iter().fold(0xCBF2_9CE4_8422_2325_u64, |h, &x| (h ^ (x as u64 + 1)).wrapping_mul(0x100_0000_01B3));
    h ^= h >> 32;
    h = h.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    h ^= h >> 32;
    h.max(1)
}

/// 唯讀的檔案映射，中文模型與英文模型共用
pub(crate) struct Mapping {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    /// 保持開啟：分享模式不含寫入，映射期間沒有人能改寫檔案
    _file: File,
}

// SAFETY: 映射內容唯讀，且在 Drop 之前位址不變
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(crate) fn open(path: &Path) -> Option<Mapping> {
        let share = (FILE_SHARE_READ | FILE_SHARE_DELETE).0;
        let file = OpenOptions::new().read(true).share_mode(share).open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        // SAFETY: file 在呼叫期間有效；view 成功後由 Drop 釋放，不再需要 mapping 的控制代碼
        let view = unsafe {
            let m = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, PCWSTR::null()).ok()?;
            let view = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
            let _ = CloseHandle(m);
            view
        };
        (!view.Value.is_null()).then_some(Mapping { view, len, _file: file })
    }

    /// 從位元組位移 at 起的 n 個 T；超出檔案或沒有對齊時為 None
    pub(crate) fn slice<T: Pod>(&self, at: u64, n: usize) -> Option<&'static [T]> {
        let at = usize::try_from(at).ok()?;
        let end = n.checked_mul(size_of::<T>())?.checked_add(at)?;
        if end > self.len || !at.is_multiple_of(align_of::<T>()) {
            return None;
        }
        // SAFETY: 範圍與對齊已檢查（view 以 64 KiB 對齊），T 接受任何位元內容。
        // 'static 只在這個 crate 內使用：各模型與 Mapping 同生命期，公開函式不回傳 'static
        Some(unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>().add(at).cast(), n) })
    }
}

impl Mapping {
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: view 來自 MapViewOfFile，只在這裡釋放一次
        let _ = unsafe { UnmapViewOfFile(self.view) };
    }
}

/// 任何位元內容都有效的型別
///
/// # Safety
/// 實作者不得有填充位元組或無效的位元組合
pub(crate) unsafe trait Pod: Copy + 'static {}
unsafe impl Pod for u8 {}
unsafe impl Pod for u16 {}
unsafe impl Pod for u32 {}
unsafe impl Pod for u64 {}
unsafe impl Pod for f32 {}
unsafe impl Pod for [u32; 2] {}
unsafe impl Pod for Entry {}

/// n-gram 的後接詞（各歷史內依詞 id 排序）與量化後的機率
struct Successors {
    words: &'static [u32],
    // 第 3 版把機率放進詞號的低 15 位元。第 2 版另存機率，供舊版比較。
    probs: Option<&'static [u16]>,
}

impl Successors {
    /// 在 r 範圍內二分搜尋 w；內容損壞導致範圍無效時視為沒有
    fn find(&self, r: Range<u32>, w: u32) -> Option<usize> {
        let start = r.start as usize;
        let words = self.words.get(start..r.end as usize)?;
        let index = match self.probs {
            Some(_) => words.binary_search(&w),
            None => words.binary_search_by_key(&w, |v| v >> 15),
        };
        index.ok().map(|i| start + i)
    }

    fn log_prob(&self, r: Range<u32>, w: u32) -> Option<f32> {
        let i = self.find(r, w)?;
        Some(match self.probs {
            Some(p) => p[i] as f32 * UNIT,
            None => (self.words[i] & 32767) as f32 * (2. * UNIT),
        })
    }
}

pub struct Model {
    reading: std::sync::OnceLock<Vec<Syl>>,
    max_len: usize,
    /// 第 3 版按指紋排序，只儲存非空列的起點。
    keys: &'static [u64],
    slots: &'static [[u32; 2]],
    starts: &'static [u32],
    registered: &'static [u32],
    entries: &'static [Entry],
    uni: &'static [f32],
    backoff: &'static [f32],
    bi_index: &'static [u32],
    bi: Successors,
    tri_index: &'static [u32],
    tri_rank: &'static [[u32; 2]],
    tri_backoff: &'static [u16],
    tri: Successors,
    text_offsets: &'static [u32],
    chars: &'static [char],
    _map: Mapping,
}

impl Model {
    /// 格式不符或檔案被截斷時回傳 None
    pub fn load(path: &Path) -> Option<Model> {
        let map = Mapping::open(path)?;
        let head = map.slice::<u32>(0, 8)?;
        let off = map.slice::<u64>(32, 16)?;
        if head[0] != MAGIC || !matches!(head[1], 2 | VERSION) || off[14] != map.len as u64 {
            return None; // off[14] = 檔案總長，擋掉截斷檔
        }
        let [v, table, n_entries, n_bi, n_chars, max_len] = [2, 3, 4, 5, 6, 7].map(|i| head[i] as usize);
        let (v_ends, bi_ends) = (v.checked_add(1)?, n_bi.checked_add(1)?); // 32 位元下損壞的個數會溢位
        let packed = head[1] == VERSION;
        let rows = if packed { usize::try_from(off[15]).ok()?.checked_add(1)? } else { bi_ends };
        let tri_index = map.slice::<u32>(off[10], rows)?;
        let n_tri = tri_index[rows - 1] as usize;
        let successors =
            |i: usize, n| Some(Successors { words: map.slice(off[i], n)?, probs: if packed { None } else { Some(map.slice(off[i + 1], n)?) } });
        let raw_chars = map.slice::<u32>(off[9], n_chars)?;
        if !raw_chars.iter().all(|&c| char::from_u32(c).is_some()) {
            return None;
        }
        // SAFETY: char 與 u32 的大小、對齊相同，且每個值都已確認是合法的 char
        let chars = unsafe { std::slice::from_raw_parts(raw_chars.as_ptr().cast::<char>(), n_chars) };
        let model = Model {
            reading: std::sync::OnceLock::new(),
            max_len,
            keys: map.slice(off[0], table)?,
            slots: if packed { &[] } else { map.slice(off[1], table)? },
            starts: if packed { map.slice(off[1], table.checked_add(1)?)? } else { &[] },
            registered: if packed { map.slice(off[13], usize::try_from(off[14].checked_sub(off[13])?).ok()? / 4)? } else { &[] },
            entries: map.slice(off[2], n_entries)?,
            uni: map.slice(off[3], v)?,
            backoff: map.slice(off[4], v)?,
            bi_index: map.slice(off[5], v_ends)?,
            bi: successors(6, n_bi)?,
            tri_index,
            tri_rank: if packed { map.slice(off[11], n_bi.div_ceil(32))? } else { &[] },
            tri_backoff: if packed { &[] } else { map.slice(off[11], n_bi)? },
            tri: successors(12, n_tri)?,
            text_offsets: map.slice(off[8], v_ends)?,
            chars,
            _map: map,
        };
        model.consistent().then_some(model)
    }

    /// 只檢查小的表；大的 n-gram 表改在使用時檢查範圍，避免載入時就讀進全部頁面
    fn consistent(&self) -> bool {
        let valid = if self.starts.is_empty() {
            self.keys.len().is_power_of_two()
        } else {
            self.keys.is_sorted() && self.starts.is_sorted() && self.starts.last().copied() == Some(self.entries.len() as u32)
        };
        valid
            && self.max_len > 0
            && self.text_offsets.is_sorted()
            && self.text_offsets.last().is_some_and(|&n| n as usize <= self.chars.len())
            && self.entries.iter().all(|e| (e.word as usize) < self.uni.len())
    }

    pub fn max_len(&self) -> usize {
        self.max_len
    }

    pub(crate) fn registered(&self, word: u32) -> bool {
        self.registered.binary_search(&word).is_ok()
    }

    pub(crate) fn reading(&self, c: char) -> Option<Syl> {
        let index = u16::try_from(c as u32).ok()? as usize;
        let syl = self.reading.get_or_init(|| {
            let mut best = vec![f32::NEG_INFINITY; 65536];
            let mut ids = vec![0; 65536];
            for syl in 1..6160 {
                for e in self.lookup(&[syl]) {
                    if let [ch] = self.text(e.word) {
                        let i = *ch as usize;
                        if i < best.len() && e.emis > best[i] {
                            best[i] = e.emis;
                            ids[i] = syl;
                        }
                    }
                }
            }
            ids
        })[index];
        (syl != 0).then_some(syl)
    }

    pub fn lookup(&self, s: &[Syl]) -> &[Entry] {
        if s.is_empty() || s.len() > self.max_len {
            return &[];
        }
        let h = hash_syllables(s);
        if !self.starts.is_empty() {
            let Ok(i) = self.keys.binary_search(&h) else { return &[] };
            return &self.entries[self.starts[i] as usize..self.starts[i + 1] as usize];
        }
        let mask = self.keys.len() - 1;
        for i in 0..self.keys.len() {
            let i = (h as usize).wrapping_add(i) & mask;
            if self.keys[i] == h {
                let [start, n] = self.slots[i].map(|x| x as usize);
                return self.entries.get(start..start.saturating_add(n)).unwrap_or(&[]);
            }
            if self.keys[i] == 0 {
                break;
            }
        }
        &[]
    }

    /// 這個讀音的這個詞
    pub fn find(&self, s: &[Syl], text: &[char]) -> Option<u32> {
        self.lookup(s).iter().map(|e| e.word).find(|&w| self.text(w) == text)
    }

    pub fn valid_syllable(&self, s: Syl) -> bool {
        !self.lookup(&[s]).is_empty()
    }

    pub fn uni(&self, w: u32) -> f32 {
        self.uni[w as usize]
    }

    fn bi_range(&self, v: u32) -> Range<u32> {
        self.bi_index[v as usize]..self.bi_index[v as usize + 1]
    }

    /// log P(w | v)；v = 0 為句首
    pub fn bigram(&self, v: u32, w: u32) -> f32 {
        self.bi.log_prob(self.bi_range(v), w).unwrap_or_else(|| self.backoff[v as usize] + self.uni(w))
    }

    /// trigram 歷史 (u, v) 的代號；沒有資料時為 None。每個歷史查一次，之後重複使用
    pub fn context(&self, u: u32, v: u32) -> Option<u32> {
        let k = self.bi.find(self.bi_range(u), v)?;
        if !self.starts.is_empty() {
            let [base, mask] = *self.tri_rank.get(k / 32)?;
            let bit = 1u32 << (k % 32);
            if mask & bit == 0 {
                return None;
            }
            let row = base.checked_add((mask & (bit - 1)).count_ones())?;
            return ((row as usize) < self.tri_index.len() - 1).then_some(row);
        }
        (self.tri_index[k] != self.tri_index[k + 1]).then_some(k as u32)
    }

    /// log P(w | ctx, v)
    pub fn trigram(&self, ctx: Option<u32>, v: u32, w: u32) -> f32 {
        let Some(k) = ctx.map(|c| c as usize) else { return self.bigram(v, w) };
        if !self.starts.is_empty() {
            let begin = self.tri_index[k];
            let end = self.tri_index[k + 1];
            let mask = (1 << 20) - 1;
            return self
                .tri
                .log_prob((begin & mask)..(end & mask), w)
                .unwrap_or_else(|| (begin >> 20) as f32 * (8. * UNIT) + self.bigram(v, w));
        }
        self.tri.log_prob(self.tri_index[k]..self.tri_index[k + 1], w).unwrap_or_else(|| self.tri_backoff[k] as f32 * UNIT + self.bigram(v, w))
    }

    pub fn text(&self, w: u32) -> &[char] {
        let w = w as usize;
        &self.chars[self.text_offsets[w] as usize..self.text_offsets[w + 1] as usize]
    }
}
