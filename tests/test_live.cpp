// 安裝後實機測試：經由系統註冊啟用輸入法，在傳統 EDIT 用 SendInput 走完整的 Windows 按鍵路徑。
// RichEdit 由 test_tip 測試，各種應用程式由 test_apps 測試。每次送鍵前確認前景是自己的視窗，否則中止。
#include <initguid.h>
#include "ids.h"
#include "tsf_compat.h"
#include "check.h"
#include "live_guard.h"
#include "typing.h"
static HWND W, E;
static void Pump(int ms) { DWORD t = GetTickCount(); MSG m; do { while (PeekMessageW(&m, 0, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); } Sleep(1); } while (GetTickCount() - t < (DWORD)ms); }
static std::wstring Doc() { wchar_t b[1024]; GetWindowTextW(E, b, 1024); return b; }
// 傳統 EDIT 的組字內容放在 IMM 組字字串，尚未進入視窗文字；本測試一律在文末輸入，直接相接即可
static std::wstring Text() {
  std::wstring t = Doc();
  HIMC h = ImmGetContext(E); wchar_t b[512]; LONG n = h ? ImmGetCompositionStringW(h, GCS_COMPSTR, b, sizeof b) : 0; if (h) ImmReleaseContext(E, h);
  return n > 0 ? t + std::wstring(b, n / 2) : t;
}
static void Send(int vk, bool shift = false, bool ctrl = false) {
  if (g_userInput) { puts("ABORT: user input detected"); exit(6); }
  if (GetForegroundWindow() != W) { puts("ABORT: test window lost foreground"); exit(4); }
  SendStroke({vk, shift, ctrl}); Pump(15);
}
static void Type(const char* s) { for (; *s; s++) { const Stroke k = KeyOf(*s); Send(k.vk, k.shift, k.ctrl); } }
int wmain() {
  CoInitialize(nullptr); WaitIdleAndGuard();
  W = CreateWindowExW(WS_EX_TOPMOST, L"STATIC", L"川頁 實機測試", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 200, 640, 420, 0, 0, 0, 0);
  E = CreateWindowExW(0, L"EDIT", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 10, 10, 600, 360, W, 0, 0, 0);
  BringToFront(W); SetFocus(E); Pump(300);
  // 系統註冊：用登錄的設定檔啟用，載入的是安裝資料夾的 DLL
  Com<ITfInputProcessorProfileMgr> pm; OK(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER, IID_ITfInputProcessorProfileMgr, pm.vout()) == S_OK);
  HRESULT h = pm->ActivateProfile(1 /*TF_PROFILETYPE_INPUTPROCESSOR*/, kLangId, CLSID_Chuanye, GUID_ChuanyeProfile, nullptr, 0x10000000 | 0x4 /*FORPROCESS|DONTCARECURRENTINPUTLANGUAGE*/);
  printf("activate 0x%08lx\n", h); OK(SUCCEEDED(h)); Pump(500);
  wchar_t mod[] = L"Chuanye64.dll", mod32[] = L"Chuanye32.dll"; OK(GetModuleHandleW(sizeof(void*) == 8 ? mod : mod32) != nullptr);
  // 傳統 EDIT：組字、候選窗、中英切換
  Type("su3cl3g4ru,4"); EQ(Text(), L"你好世界"); Send(VK_RETURN); EQ(Text(), L"你好世界"); Type("<"); EQ(Text(), L"你好世界，");
  Type("w8 "); Send(VK_DOWN); HWND cw = FindWindowW(L"ChuanyeCandidateWindow", nullptr); OK(cw && IsWindowVisible(cw)); Send('2'); std::wstring p = Text(); OK(p.size() == 6); OK(!cw || !IsWindowVisible(cw));
  Type("ru4vu,3u4t/6"); OK(Text().substr(0, 6) == p); Send(VK_RETURN); std::wstring q = Text(); OK(q.size() > 6 && q.substr(0, 6) == p); printf("%s\n", U(q).c_str());
  SetWindowTextW(E, L""); Send(VK_SHIFT); Pump(50); Type("ab"); EQ(Text(), L"ab"); Send(VK_SHIFT); Pump(50); Type("su3"); EQ(Text(), L"ab你"); Send(VK_RETURN);
  // 傳統 EDIT 不提供前文，所以沒有英文補字，Tab 留給應用程式
  SetWindowTextW(E, L""); Send(VK_SHIFT); Pump(50); Type("see you tomor"); Pump(100); Send(VK_TAB); EQ(Text(), L"see you tomor\t"); Send(VK_SHIFT); Pump(50);
  // 停用左 Shift：右邊的 Shift 仍然切換，左邊的不切換。按鍵事件發生時，執行緒的按鍵狀態還沒更新，只有 lParam 分得出左右
  { wchar_t home[MAX_PATH]; OK(GetEnvironmentVariableW(L"CHUANYE_HOME", home, MAX_PATH) > 0);
    FILE* f = _wfopen((std::wstring(home) + L"\\config.ini").c_str(), L"w"); OK(f != nullptr); if (f) { fputs("[chuanye]\ndisable_left_shift=1\n", f); fclose(f); }
    SetWindowTextW(E, L""); Type("su3"); Send(VK_RETURN); EQ(Text(), L"你");      // 第一個中文按鍵重新讀取設定
    Send(VK_RSHIFT); Pump(50); Type("ab"); EQ(Text(), L"你ab");
    Send(VK_LSHIFT); Pump(50); Type("cd"); EQ(Text(), L"你abcd");
    Send(VK_RSHIFT); Pump(50); Type("su3"); EQ(Text(), L"你abcd你"); Send(VK_RETURN); }
  printf("%d checks, %d failures\n", checks, fails); return fails != 0;
}
