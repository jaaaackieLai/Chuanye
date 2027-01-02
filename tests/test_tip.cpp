// TSF 整合測試（不需安裝）：直接載入 DLL，對 RichEdit 的 TSF context 送按鍵。
// test_tip.exe Chuanye64.dll [截圖.bmp]
#include <initguid.h>
#include "ids.h"
#include "tsf_compat.h"
#include "check.h"
#include "live_guard.h"
#include "typing.h"
#include <richedit.h>
static HWND W, E; static Com<ITfThreadMgr> tm; static Com<ITfKeyEventSink> ks; static Com<ITipEx> tip;
static void Pump(int ms = 0) { DWORD t = GetTickCount(); MSG m; do { while (PeekMessageW(&m, 0, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); } if (ms) Sleep(5); } while (GetTickCount() - t < (DWORD)ms); }
static Com<ITfContext> Ctx() { Com<ITfDocumentMgr> d; Com<ITfContext> c; if (SUCCEEDED(tm->GetFocus(d.out())) && d) d->GetTop(c.out()); return c; }
static std::wstring Text() { wchar_t b[1024]; GetWindowTextW(E, b, 1024); return b; }
// 從全部放開的狀態開始：使用者可能正按著 Alt 或開著 Caps Lock，新的執行緒會沿用
static void Modifiers(bool shift = false, bool ctrl = false, bool alt = false, bool caps = false) {
  BYTE k[256] = {};
  k[VK_SHIFT] = shift ? 0x80 : 0; k[VK_CONTROL] = ctrl ? 0x80 : 0; k[VK_MENU] = alt ? 0x80 : 0;
  k[VK_CAPITAL] = caps ? 1 : 0;
  SetKeyboardState(k);
}
static bool Key(int vk, bool shift = false, bool ctrl = false, bool alt = false, bool caps = false) {
  if (g_userInput) { puts("ABORT: user input detected"); ExitProcess(6); }
  // TSF 測試能模擬鍵盤，但 Shift 切換會讀取系統滑鼠鍵。拖曳時先等按鍵放開。
  if (vk == VK_SHIFT) {
    const DWORD start = GetTickCount();
    while ((GetAsyncKeyState(VK_LBUTTON) | GetAsyncKeyState(VK_RBUTTON)) & 0x8000) {
      if (GetTickCount() - start > 5000) { puts("Shift test blocked by mouse button"); ExitProcess(6); }
      Pump(20);
    }
  }
  auto c = Ctx(); if (!c) { puts("no context"); fails++; return false; }
  WINBOOL t = 0, e = 0; Modifiers(shift, ctrl, alt, caps); ks->OnTestKeyDown(c.p, vk, 0, &t); if (t) ks->OnKeyDown(c.p, vk, 0, &e); OK(t == e);
  WINBOOL u; ks->OnTestKeyUp(c.p, vk, 0, &u); Modifiers(); Pump(); return e;
}
static void Type(const char* s) { for (; *s; s++) { const Stroke k = KeyOf(*s); Key(k.vk, k.shift, k.ctrl); } }
// 應用程式自己插入字母：按鍵不被攔截，再由 RichEdit 處理 WM_CHAR
static void English(const char* s) { for (; *s; s++) { OK(!Key(*s == ' ' ? VK_SPACE : *s - 32)); SendMessageW(E, WM_CHAR, *s, 0); } Pump(100); }
static HWND Cand() { return FindWindowW(L"ChuanyeCandidateWindow", nullptr); }
static void Shot(HWND h, const wchar_t* path) {
  RECT r; GetClientRect(h, &r); int w = r.right, n = r.bottom; HDC s = GetDC(h), d = CreateCompatibleDC(s); BITMAPINFO bi = {}; bi.bmiHeader = {sizeof(BITMAPINFOHEADER), w, n, 1, 32, BI_RGB, 0, 0, 0, 0, 0}; void* b; HBITMAP bm = CreateDIBSection(d, &bi, 0, &b, 0, 0); SelectObject(d, bm);
  PrintWindow(h, d, PW_CLIENTONLY | 2); GdiFlush(); BITMAPFILEHEADER f = {0x4D42, (DWORD)(54 + w * n * 4), 0, 0, 54}; FILE* o = _wfopen(path, L"wb"); fwrite(&f, 14, 1, o); fwrite(&bi.bmiHeader, 40, 1, o); fwrite(b, w * n * 4, 1, o); fclose(o);
}
int wmain(int argc, wchar_t** argv) {
  const HWND before = GetForegroundWindow(); CoInitialize(nullptr); LoadLibraryW(L"Msftedit.dll"); const bool quiet = argc > 2 && !wcscmp(argv[argc - 1], L"--background"); if (quiet) argc--; else WaitIdleAndGuard();   // --background：不搶前景
  HMODULE dll = LoadLibraryW(argv[1]); if (!dll) { printf("load failed %lu\n", GetLastError()); return 2; }
  auto get = (HRESULT(WINAPI*)(REFCLSID, REFIID, void**))(void*)GetProcAddress(dll, "DllGetClassObject"); auto can = (HRESULT(WINAPI*)())(void*)GetProcAddress(dll, "DllCanUnloadNow");
  Com<IClassFactory> cf; OK(get(CLSID_Chuanye, IID_IClassFactory, cf.vout()) == S_OK); OK(cf->CreateInstance(nullptr, IID_TipEx, tip.vout()) == S_OK);
  OK(CoCreateInstance(CLSID_TF_ThreadMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfThreadMgr, tm.vout()) == S_OK); TfClientId tid = 0; OK(tm->Activate(&tid) == S_OK);
  W = CreateWindowExW(0, L"STATIC", L"川頁 自動測試", WS_OVERLAPPEDWINDOW | (quiet ? 0 : WS_VISIBLE), 200, 200, 640, 420, 0, 0, 0, 0); if (quiet) ShowWindow(W, SW_SHOWNOACTIVATE); E = CreateWindowExW(0, L"RICHEDIT50W", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 10, 10, 600, 360, W, 0, 0, 0);
  SendMessageW(E, EM_SETEDITSTYLE, SES_USECTF, SES_USECTF); if (quiet) { if (!FocusBehind(W, E, before)) return 4; } else { SetForegroundWindow(W); SetFocus(E); } Pump(200);
  if (!Ctx()) { puts("RichEdit has no TSF context"); return 3; }
  OK(tip->ActivateEx(tm.p, tid, 0) == S_OK); OK(SUCCEEDED(tip->QueryInterface(IID_ITfKeyEventSink, ks.vout())));
  // 候選窗：打字時不出現，按 ↓ 或空白鍵才打開
  for (int vk : {VK_DOWN, VK_SPACE}) { SetWindowTextW(E, L""); Type("su3cl3"); OK(!Cand() || !IsWindowVisible(Cand())); OK(Key(vk)); OK(Cand() && IsWindowVisible(Cand())); Key(VK_ESCAPE); Key(VK_ESCAPE); Key(VK_ESCAPE); } SetWindowTextW(E, L"");
  // 中文模式開著 Caps Lock：按住 Shift 打大寫，放開後繼續打注音。
  {
    auto locked = [](int vk, bool shift = false) { return Key(vk, shift, false, false, true); };
    OK(locked('A', true)); EQ(Text(), L"A");
    OK(locked('S')); OK(locked('U')); OK(locked('3')); OK(locked('B', true));
    OK(locked(VK_RETURN)); EQ(Text(), L"A你B");
    SetWindowTextW(E, L"");
  }
  // 基本輸入
  Type("su3"); EQ(Text(), L"你"); Type("cl"); EQ(Text(), L"你ㄏㄠ"); Type("3"); EQ(Text(), L"你好"); Type("g4ru,4"); EQ(Text(), L"你好世界"); OK(Key(VK_RETURN)); EQ(Text(), L"你好世界"); OK(!Key(VK_RETURN)); OK(!Key(VK_BACK));
  // 第二段接在後面；標點留在組字區
  Type("<ji3"); EQ(Text(), L"你好世界，我"); Key(VK_LEFT); Type("su3"); EQ(Text(), L"你好世界，你我"); Key(VK_ESCAPE); EQ(Text(), L"你好世界");
  // 鍵盤上每個符號鍵，走真正的 TSF 按鍵介面（前面先有一個字，處於組字中）
  { struct { int vk; const wchar_t *plain, *shift, *ctrl, *both, *tick; } K[] = {   // 直接按、Shift、Ctrl、Ctrl + Shift、` 之後
      {VK_OEM_COMMA, 0, L"<", L"，", 0, L"，"}, {VK_OEM_PERIOD, 0, L">", L"。", 0, L"。"}, {VK_OEM_2, 0, L"?", 0, L"？", L"／"}, {VK_OEM_1, 0, L":", L"；", L"：", L"；"}, {VK_OEM_7, L"'", L"\"", L"、", 0, L"、"},
      {VK_OEM_4, L"[", L"{", L"【", L"｛", L"［"}, {VK_OEM_6, L"]", L"}", L"】", L"｝", L"］"}, {VK_OEM_5, L"\\", L"|", 0, 0, L"＼"}, {VK_OEM_PLUS, L"=", L"+", 0, 0, L"＝"}, {VK_OEM_MINUS, 0, L"_", 0, 0, L"－"}, {VK_OEM_3, 0, L"~", 0, 0, L"‵"},
      {'1', 0, L"!", 0, L"！", L"１"}, {'2', 0, L"@", 0, 0, L"２"}, {'3', 0, L"#", 0, 0, L"３"}, {'4', 0, L"$", 0, 0, L"４"}, {'5', 0, L"%", 0, 0, L"５"}, {'6', 0, L"^", 0, 0, L"６"}, {'7', 0, L"&", 0, 0, L"７"}, {'8', 0, L"*", 0, 0, L"８"}, {'9', 0, L"(", 0, L"｢", L"９"}, {'0', 0, L")", 0, L"｣", L"０"}};
    for (auto& k : K) for (int m = 0; m < 5; m++) { const wchar_t* w = m == 0 ? k.plain : m == 1 ? k.shift : m == 2 ? k.ctrl : m == 3 ? k.both : k.tick; if (!w) continue; SetWindowTextW(E, L""); Type("ji3"); if (m == 4) { OK(Key(VK_OEM_3)); EQ(Text(), L"我`"); } OK(Key(k.vk, m == 1 || m == 3, m == 2 || m == 3)); Key(VK_RETURN); EQ(Text(), std::wstring(L"我") + w); }
    // 統一的測試字串
    { auto send = [](Stroke k) { bool e = Key(k.vk, k.shift, k.ctrl, k.alt); if (k.ch) { OK(!e); SendMessageW(E, WM_CHAR, k.ch, 0); } else OK(e); }; auto toggle = [] { Key(VK_SHIFT, true); };
      SetWindowTextW(E, L""); TypeChinese(send, toggle); EQ(Text(), kChinese); SetWindowTextW(E, L""); TypeEnglish(send, toggle); EQ(Text(), kEnglish);
      SetWindowTextW(E, L""); Type("3467"); EQ(Text(), L"ˇˋˊ˙"); OK(Key(VK_RETURN)); EQ(Text(), L"ˇˋˊ˙");   // 前面沒有注音的聲調鍵
      SetWindowTextW(E, L""); OK(Key('1', true, true, true)); Key(VK_RETURN); EQ(Text(), L"！"); OK(!Key('1', false, true, true)); }   // Ctrl + Alt + !
    SetWindowTextW(E, L""); OK(Key(VK_OEM_PLUS, true)); EQ(Text(), L"+"); OK(!Key(VK_RETURN));   // 沒有組字時，半形符號直接送出
    Key(VK_OEM_3); Key(VK_DOWN); OK(Cand() && IsWindowVisible(Cand())); Key('3'); EQ(Text(), L"+、"); OK(!Key(VK_RETURN));   // 符號表
    // 沒有組字時：Ctrl + , . ; ' 留在組字區；Ctrl + / 與 Ctrl + -（註解、縮小）以及 Ctrl + C 留給程式
    SetWindowTextW(E, L""); OK(Key(VK_OEM_COMMA, false, true)); OK(Key(VK_OEM_PERIOD, false, true)); OK(Key(VK_OEM_1, false, true)); OK(Key(VK_OEM_7, false, true)); EQ(Text(), L"，。；、"); OK(!Key(VK_OEM_2, false, true)); OK(!Key(VK_OEM_MINUS, false, true)); OK(!Key('C', false, true)); OK(!Key('V', false, true)); OK(Key(VK_RETURN)); EQ(Text(), L"，。；、");
    SetWindowTextW(E, L""); Type("su3cl3g4ru,4"); Key(VK_RETURN); Type("<"); }
  // 候選窗
  Type("g4"); OK(!Cand() || !IsWindowVisible(Cand())); Key(VK_DOWN); OK(Cand() && IsWindowVisible(Cand())); RECT wr, er; GetWindowRect(Cand(), &wr); GetWindowRect(E, &er); OK(wr.left >= er.left - 5 && wr.top > er.top && wr.top < er.top + 120); printf("cand rect %ld,%ld %ldx%ld  edit %ld,%ld\n", wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top, er.left, er.top);
  if (argc > 2) { Pump(100); Shot(Cand(), argv[2]); } Key('3'); OK(!IsWindowVisible(Cand())); std::wstring third = Text(); OK(third.size() == 6); Key(VK_RETURN); EQ(Text(), third);
  // 滑鼠選字
  Type("w8 "); Key(VK_DOWN); RECT cr; GetClientRect(Cand(), &cr); PostMessageW(Cand(), WM_LBUTTONUP, 0, MAKELPARAM(cr.right / 2, cr.bottom / 5)); Pump(50); OK(!IsWindowVisible(Cand())); OK(Text().size() == 7); Key(VK_RETURN);
  // 翻頁時展開全部候選字：視窗變寬，高度不變；再翻一頁不改變大小；數字鍵選目前這一欄；重新打開時回到一欄
  { auto size = [] { RECT r; GetWindowRect(Cand(), &r); return SIZE{r.right - r.left, r.bottom - r.top}; }; SetWindowTextW(E, L""); Type("g4"); Key(VK_DOWN); const SIZE one = size(); Key(VK_RIGHT); const SIZE all = size(); OK(all.cx > one.cx * 3 && all.cy == one.cy);
    Key(VK_RIGHT); const SIZE next = size(); OK(next.cx == all.cx && next.cy == all.cy); std::wstring was = Text(); Key('3'); OK(!IsWindowVisible(Cand())); OK(Text().size() == 1 && Text() != was); Key(VK_HOME); Key(VK_DOWN); OK(size().cx == one.cx); Key(VK_ESCAPE); Key(VK_ESCAPE); Key(VK_ESCAPE);
    // ㄧˋ 的同音字很多：展開後仍在螢幕內
    Type("u4"); Key(VK_DOWN); Key(VK_END); RECT r; GetWindowRect(Cand(), &r); MONITORINFO mi{sizeof mi}; GetMonitorInfoW(MonitorFromWindow(E, MONITOR_DEFAULTTONEAREST), &mi); OK(r.left >= mi.rcWork.left && r.right <= mi.rcWork.right && r.bottom <= mi.rcWork.bottom); printf("expanded %ldx%ld  work %ldx%ld\n", r.right - r.left, r.bottom - r.top, mi.rcWork.right - mi.rcWork.left, mi.rcWork.bottom - mi.rcWork.top);
    Key(VK_ESCAPE); Key(VK_ESCAPE); Key(VK_ESCAPE); SetWindowTextW(E, L""); }
  // Shift 切換：組字中切換會送出已打的字；英文模式不攔截字母
  // 先讓 RichEdit 處理上一個案例清空文字的通知，再檢查第一個按鍵和組字。
  Pump(50); OK(Key('S')); EQ(Text(), L"ㄋ"); Type("u3"); EQ(Text(), L"你");
  Type("cl3"); Key(VK_SHIFT, true); EQ(Text(), L"你好"); OK(!Key('A')); Key(VK_SHIFT, true); OK(Key('A')); Key(VK_BACK); EQ(Text(), L"你好");
  // 英文模式：六組 Ctrl 快捷鍵直接送出中文標點，接著仍可打英文
  SetWindowTextW(E, L""); Key(VK_SHIFT, true); English("abc");
  for (int vk : {VK_OEM_COMMA, VK_OEM_PERIOD, VK_OEM_1, VK_OEM_7, VK_OEM_4, VK_OEM_6}) OK(Key(vk, false, true));
  OK(!Key(VK_RETURN)); English("xyz"); EQ(Text(), L"abc，。；、【】xyz");
  // 其他組合留給應用程式，數字鍵台的小數點也不算句號鍵
  OK(!Key(VK_OEM_1, true, true)); OK(!Key(VK_OEM_COMMA, false, true, true));
  OK(!Key(VK_DECIMAL, false, true)); OK(!Key(VK_OEM_2, false, true)); OK(!Key('C', false, true));
  EQ(Text(), L"abc，。；、【】xyz");
  // 有補字時直接送出標點，不補完單字
  SetWindowTextW(E, L""); English("see you tomor"); OK(ShownCandidate());
  OK(Key(VK_OEM_COMMA, false, true)); OK(!ShownCandidate()); OK(!Key(VK_TAB)); EQ(Text(), L"see you tomor，");
  // 英文補字：真正的 RichEdit，補字窗在游標旁，Tab 只在補字窗顯示時攔截
  SetWindowTextW(E, L""); OK(!Key(VK_TAB)); English("see you tomor"); EQ(Text(), L"see you tomor"); OK(ShownCandidate());
  { RECT h; GetWindowRect(ShownCandidate(), &h); POINTL p; SendMessageW(E, EM_POSFROMCHAR, (WPARAM)&p, 13); POINT q = {p.x, p.y}; ClientToScreen(E, &q); OK(abs(h.left - q.x) < 20 && h.top > q.y && h.top < q.y + 80); printf("hint rect %ld,%ld  caret %ld,%ld\n", h.left, h.top, q.x, q.y); }
  OK(Key(VK_TAB)); EQ(Text(), L"see you tomorrow"); Pump(50); OK(!ShownCandidate()); OK(!Key(VK_TAB)); English(" mornin"); OK(!ShownCandidate());
  // 上下鍵只改變選取列。繼續打字後，Tab 採用新字首的第一個補字。
  SetWindowTextW(E, L""); English("see you t"); OK(Key(VK_DOWN)); EQ(Text(), L"see you t"); OK(Key(VK_TAB)); EQ(Text(), L"see you tonight");
  SetWindowTextW(E, L""); English("see you t"); OK(Key(VK_UP)); English("o"); OK(Key(VK_TAB)); EQ(Text(), L"see you tomorrow");
  SetWindowTextW(E, L""); English("see you t"); OK(ShownCandidate()); OK(!Key(VK_DOWN, true)); OK(!ShownCandidate());
  SetWindowTextW(E, L""); English("Thank you very mu"); OK(ShownCandidate()); SendMessageW(E, EM_SETSEL, 5, 5); Pump(50); OK(!Key(VK_TAB)); OK(!ShownCandidate()); EQ(Text(), L"Thank you very mu");
  SetWindowTextW(E, L""); English("see you tomor"); OK(ShownCandidate()); SetWindowLongW(E, GWL_STYLE, GetWindowLongW(E, GWL_STYLE) | ES_PASSWORD); English("r"); OK(!ShownCandidate()); SetWindowLongW(E, GWL_STYLE, GetWindowLongW(E, GWL_STYLE) & ~ES_PASSWORD);
  SetWindowTextW(E, L""); English("see you tomor"); OK(ShownCandidate()); Key(VK_SHIFT, true); OK(!ShownCandidate()); Type("su3"); EQ(Text(), L"see you tomor你"); Key(VK_RETURN); OK(!Key(VK_TAB)); Pump(500);
  // 失焦：文字保留、組字結束、候選窗關閉
  SetWindowTextW(E, L""); Type("su3cl3"); Key(VK_DOWN); HWND e2 = CreateWindowExW(0, L"RICHEDIT50W", L"", WS_CHILD | WS_VISIBLE, 10, 380, 600, 20, W, 0, 0, 0); SendMessageW(e2, EM_SETEDITSTYLE, SES_USECTF, SES_USECTF); SetFocus(e2); Pump(50); EQ(Text(), L"你好"); OK(!Cand() || !IsWindowVisible(Cand())); SetFocus(E); Pump(50); OK(!Key(VK_RETURN));
  // 長文自動分段送出，不遺失文字
  SetWindowTextW(E, L""); for (int i = 0; i < 30; i++) Type("su3cl3"); Key(VK_RETURN); std::wstring want; for (int i = 0; i < 30; i++) want += L"你好"; EQ(Text(), want);
  // 顯示屬性、反覆啟用停用、物件釋放
  Com<IAttrProvider> ap; OK(tip->QueryInterface(IID_AttrProvider, ap.vout()) == S_OK); Com<IEnumTfDisplayAttributeInfo> en; OK(ap->EnumDisplayAttributeInfo(en.out()) == S_OK); ITfDisplayAttributeInfo* ai[3]; ULONG n; OK(en->Next(3, ai, &n) == S_FALSE && n == 2); for (ULONG i = 0; i < n; i++) ai[i]->Release(); en.reset(); ap.reset();
  for (int i = 0; i < 20; i++) { Type("su3"); OK(tip->Deactivate() == S_OK); OK(tip->ActivateEx(tm.p, tid, 0) == S_OK); }
  tip->Deactivate(); ks.reset(); tip.reset(); cf.reset(); Pump(50); OK(can() == S_OK);
  // 模型佔 100 MB 位址空間，而且不會釋放：DLL 要留在行程內，否則每次重新載入都會再佔一份
  FreeLibrary(dll); OK(GetModuleHandleW(argv[1]) == dll); DestroyWindow(W); tm->Deactivate(); tm.reset();
  printf("%d checks, %d failures\n", checks, fails); return fails != 0;
}
