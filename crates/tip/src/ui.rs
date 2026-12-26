//! 交給系統的小型 COM 物件：顯示屬性、候選清單、工作列按鈕
use crate::{
    com::{Slot, Sta},
    service::Core,
};
use common::{gdi, ids::*, theme_is_dark};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Ole::{CONNECT_E_ADVISELIMIT, CONNECT_E_CANNOTCONNECT, CONNECT_E_NOCONNECTION},
        UI::{TextServices::*, WindowsAndMessaging::*},
    },
    core::*,
};

// ---------------------------------------------------------------- 顯示屬性
#[implement(ITfDisplayAttributeInfo, Agile = false)]
struct AttrInfo(Sta<bool>);

/// `active`：正在選字的部分
pub fn attr_info(active: bool) -> ITfDisplayAttributeInfo {
    AttrInfo(Sta::new(active)).into()
}

impl ITfDisplayAttributeInfo_Impl for AttrInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(if *self.0.get()? { GUID_ATTR_ACTIVE } else { GUID_ATTR_INPUT })
    }
    fn GetDescription(&self) -> Result<BSTR> {
        Ok(if *self.0.get()? { "選字中" } else { "輸入中" }.into())
    }
    fn GetAttributeInfo(&self, out: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        let active = *self.0.get()?;
        let info = TF_DISPLAYATTRIBUTE {
            lsStyle: if active { TF_LS_SOLID } else { TF_LS_DOT },
            fBoldLine: active.into(),
            bAttr: if active { TF_ATTR_TARGET_CONVERTED } else { TF_ATTR_INPUT },
            ..Default::default()
        };
        // SAFETY: 呼叫端提供可寫入的結構
        unsafe { out.write(info) };
        Ok(())
    }
    fn SetAttributeInfo(&self, _: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Reset(&self) -> Result<()> {
        Ok(())
    }
}

#[implement(IEnumTfDisplayAttributeInfo, Agile = false)]
struct AttrEnum(Sta<Cell<u32>>);

pub fn attr_enum(next: u32) -> IEnumTfDisplayAttributeInfo {
    AttrEnum(Sta::new(Cell::new(next))).into()
}

impl IEnumTfDisplayAttributeInfo_Impl for AttrEnum_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(attr_enum(self.0.get()?.get()))
    }
    fn Next(&self, count: u32, out: *mut Option<ITfDisplayAttributeInfo>, fetched: *mut u32) -> Result<()> {
        let next = self.0.get()?;
        let n = count.min(2 - next.get());
        for i in 0..n {
            // SAFETY: 呼叫端提供 count 個元素；內容可能未初始化，所以用 write
            unsafe { out.add(i as usize).write(Some(attr_info(next.get() + i == 1))) };
        }
        next.set(next.get() + n);
        if !fetched.is_null() {
            // SAFETY: 不是 null 就可以寫入
            unsafe { fetched.write(n) };
        }
        if n < count { Err(S_FALSE.into()) } else { Ok(()) }     // Result<()> 只能用 Err 表達 S_FALSE
    }
    fn Reset(&self) -> Result<()> {
        self.0.get()?.set(0);
        Ok(())
    }
    fn Skip(&self, count: u32) -> Result<()> {
        let next = self.0.get()?;
        next.set(next.get().saturating_add(count).min(2));
        Ok(())
    }
}

// ---------------------------------------------------------------- 候選清單
/// UI-less 模式（全螢幕遊戲等由應用程式自己畫候選窗）的資料來源
#[implement(ITfCandidateListUIElementBehavior, Agile = false)]
pub struct CandUi(Sta<RefCell<Weak<Core>>>);

impl CandUi {
    pub fn new(core: &Rc<Core>) -> CandUi {
        CandUi(Sta::new(RefCell::new(Rc::downgrade(core))))
    }
    pub fn detach(&self) {
        if let Ok(c) = self.0.get() {
            c.take();
        }
    }
    /// 服務已停用時回傳預設值
    fn with<T: Default>(&self, f: impl FnOnce(&Rc<Core>) -> Result<T>) -> Result<T> {
        let core = self.0.get()?.borrow().upgrade();
        core.map_or_else(|| Ok(T::default()), |c| c.guard(|| f(&c)))
    }
    fn count(&self) -> Result<u32> {
        self.with(|c| Ok(c.ed(|e| e.cands().len() as u32)))
    }
    fn selection(&self) -> Result<u32> {
        self.with(|c| Ok(c.ed(|e| e.cand_index() as u32)))
    }
    fn page_size(&self) -> Result<u32> {
        Ok(self.with(|c| Ok(c.ed(|e| e.cfg.page_size as u32)))?.max(1))
    }
}

impl ITfUIElement_Impl for CandUi_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        Ok(format!("{NAME} 候選字").into())
    }
    fn GetGUID(&self) -> Result<GUID> {
        Ok(GUID_CAND_UI)
    }
    fn Show(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn IsShown(&self) -> Result<BOOL> {
        self.with(|c| Ok(c.ed(|e| e.cand_open()).into()))
    }
}
impl ITfCandidateListUIElement_Impl for CandUi_Impl {
    fn GetUpdatedFlags(&self) -> Result<u32> {
        Ok(TF_CLUIE_DOCUMENTMGR | TF_CLUIE_COUNT | TF_CLUIE_SELECTION | TF_CLUIE_STRING | TF_CLUIE_PAGEINDEX | TF_CLUIE_CURRENTPAGE)
    }
    fn GetDocumentMgr(&self) -> Result<ITfDocumentMgr> {
        let core = self.0.get()?.borrow().upgrade().ok_or(E_FAIL)?;
        // SAFETY: 沒有前置條件
        core.guard(|| unsafe { core.tm()?.GetFocus() })
    }
    fn GetCount(&self) -> Result<u32> {
        self.count()
    }
    fn GetSelection(&self) -> Result<u32> {
        self.selection()
    }
    fn GetString(&self, index: u32) -> Result<BSTR> {
        let text = self.with(|c| Ok(c.ed(|e| e.cands().get(index as usize).map(|c| c.text.iter().collect::<String>()))))?;
        Ok(text.ok_or(E_INVALIDARG)?.into())
    }
    fn GetPageIndex(&self, out: *mut u32, size: u32, pages: *mut u32) -> Result<()> {
        let page_size = self.page_size()?;
        let n = self.count()?.div_ceil(page_size);
        // SAFETY: 呼叫端提供 size 個元素；兩個指標都可以是 null
        unsafe {
            if !pages.is_null() {
                pages.write(n);
            }
            if out.is_null() {
                return Ok(());
            }
            for i in 0..n.min(size) {
                out.add(i as usize).write(i * page_size);
            }
        }
        if size < n { Err(HRESULT::from(ERROR_INSUFFICIENT_BUFFER).into()) } else { Ok(()) }
    }
    fn SetPageIndex(&self, _: *const u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn GetCurrentPage(&self) -> Result<u32> {
        Ok(self.selection()? / self.page_size()?)
    }
}
impl ITfCandidateListUIElementBehavior_Impl for CandUi_Impl {
    fn SetSelection(&self, index: u32) -> Result<()> {
        self.with(|c| {
            c.ed(|e| e.hover_cand(index as usize));
            Ok(())
        })
    }
    fn Finalize(&self) -> Result<()> {
        self.with(|c| {
            c.pick(c.ed(|e| e.cand_index()));
            Ok(())
        })
    }
    fn Abort(&self) -> Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------- 工作列的「中／英」按鈕
#[implement(ITfLangBarItemButton, ITfSource, Agile = false)]
pub struct LangButton(Sta<ButtonState>);

struct ButtonState {
    core: RefCell<Weak<Core>>,
    sink: Slot<ITfLangBarItemSink>,
}

/// 只接受一個接收器，所以代號固定
const SINK_COOKIE: u32 = 1;

impl LangButton {
    pub fn new(core: &Rc<Core>) -> LangButton {
        LangButton(Sta::new(ButtonState { core: RefCell::new(Rc::downgrade(core)), sink: Slot::default() }))
    }
    pub fn detach(&self) {
        if let Ok(s) = self.0.get() {
            s.core.take();
            s.sink.take();
        }
    }
    pub fn changed(&self) {
        if let Some(sink) = self.0.get().ok().and_then(|s| s.sink.get()) {
            // SAFETY: 沒有前置條件
            unsafe { _ = sink.OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP) };
        }
    }
    fn core(&self) -> Result<Option<Rc<Core>>> {
        Ok(self.0.get()?.core.borrow().upgrade())
    }
    fn chinese(&self) -> Result<bool> {
        Ok(self.core()?.is_some_and(|c| c.chinese()))
    }
    fn label(&self) -> Result<&'static str> {
        Ok(if self.chinese()? { "中" } else { "英" })
    }
}

impl ITfLangBarItem_Impl for LangButton_Impl {
    fn GetInfo(&self, out: *mut TF_LANGBARITEMINFO) -> Result<()> {
        let mut description = [0; TF_LBI_DESC_MAXLEN as usize];
        for (d, c) in description.iter_mut().zip(NAME.encode_utf16()) {
            *d = c;
        }
        let info = TF_LANGBARITEMINFO {
            clsidService: CLSID_CHUANYE,
            guidItem: GUID_LBI_INPUTMODE,
            dwStyle: TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY,
            ulSort: 0,
            szDescription: description,
        };
        // SAFETY: 呼叫端提供可寫入的結構
        unsafe { out.write(info) };
        Ok(())
    }
    fn GetStatus(&self) -> Result<u32> {
        Ok(0)
    }
    fn Show(&self, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetTooltipString(&self) -> Result<BSTR> {
        Ok(if self.chinese()? { "川頁：中文（按 Shift 切換英文）" } else { "川頁：英文（按 Shift 切換中文）" }.into())
    }
}
impl ITfLangBarItemButton_Impl for LangButton_Impl {
    fn OnClick(&self, click: TfLBIClick, pt: &POINT, _: *const RECT) -> Result<()> {
        let Some(core) = self.core()? else { return Ok(()) };
        core.guard(|| {
            if click == TF_LBI_CLK_RIGHT { core.show_menu(*pt) } else { core.toggle() }
            Ok(())
        })
    }
    fn InitMenu(&self, _: Ref<ITfMenu>) -> Result<()> {
        Ok(())
    }
    fn OnMenuSelect(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn GetIcon(&self) -> Result<HICON> {
        draw_icon(self.label()?)
    }
    fn GetText(&self) -> Result<BSTR> {
        Ok(self.label()?.into())
    }
}
impl ITfSource_Impl for LangButton_Impl {
    fn AdviseSink(&self, iid: *const GUID, sink: Ref<IUnknown>) -> Result<u32> {
        let state = self.0.get()?;
        // SAFETY: 呼叫端提供有效的 IID
        if unsafe { *iid } != ITfLangBarItemSink::IID {
            return Err(CONNECT_E_CANNOTCONNECT.into());
        }
        if state.sink.get().is_some() {
            return Err(CONNECT_E_ADVISELIMIT.into());
        }
        state.sink.set(sink.ok()?.cast()?);
        Ok(SINK_COOKIE)
    }
    fn UnadviseSink(&self, cookie: u32) -> Result<()> {
        let sink = if cookie == SINK_COOKIE { self.0.get()?.sink.take() } else { None };
        if sink.is_some() { Ok(()) } else { Err(CONNECT_E_NOCONNECTION.into()) }
    }
}

/// 以灰階為 alpha 畫一個字，前景依工作列深淺
fn draw_icon(label: &str) -> Result<HICON> {
    // SAFETY: 所有 GDI 物件都在這裡建立並釋放
    unsafe {
        let n = GetSystemMetrics(SM_CXSMICON).max(16);
        let mut canvas = gdi::Canvas::new(n, n)?;
        let font = gdi::font(n, FW_NORMAL, ANTIALIASED_QUALITY, w!("Microsoft JhengHei UI"));
        let old = SelectObject(canvas.dc, font.into());
        SetBkMode(canvas.dc, TRANSPARENT);
        SetTextColor(canvas.dc, COLORREF(0xFFFFFF));
        let mut r = RECT { left: 0, top: 0, right: n, bottom: n };
        let mut text: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(canvas.dc, &mut text, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP);
        SelectObject(canvas.dc, old);
        _ = DeleteObject(font.into());
        let fore = if theme_is_dark(w!("SystemUsesLightTheme")) { 255 } else { 0 };
        for p in canvas.pixels() {
            let a = *p & 255;
            let c = fore * a / 255;
            *p = a << 24 | c << 16 | c << 8 | c;
        }
        let color = canvas.into_bitmap();                    // 點陣圖還在 DC 裡時不能用來建立圖示
        let mask = CreateBitmap(n, n, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
        _ = DeleteObject(mask.into());
        _ = DeleteObject(color.into());
        icon
    }
}
