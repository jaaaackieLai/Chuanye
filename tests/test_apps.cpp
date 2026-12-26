// 跨程式實機測試：test_apps.exe <命令列>。目標視窗標題須為 "CY|內容|"。
// 暫時把工作階段的輸入法切到川頁，結束後還原。每次送鍵前確認前景仍是目標視窗。
#include <initguid.h>
#include "ids.h"
#include "tsf_compat.h"
#include "check.h"
#include "live_guard.h"
#include "typing.h"
static HWND W; static Com<ITfInputProcessorProfileMgr> pm; static TF_INPUTPROCESSORPROFILE old;
static BOOL CALLBACK Find(HWND h, LPARAM) { wchar_t b[256]; if (IsWindowVisible(h) && GetWindowTextW(h, b, 256) && !wcsncmp(b, L"CY|", 3)) { W = h; return FALSE; } return TRUE; }
static std::wstring Text() { wchar_t b[1024] = {}; GetWindowTextW(W, b, 1024); std::wstring s = b + 3; return s.substr(0, s.rfind(L'|')); }
static void Restore() { pm->ActivateProfile(old.dwProfileType, old.langid, old.clsid, old.guidProfile, old.hkl, 0x20000000); }
static void Done(int c) { Restore(); PostMessageW(W, WM_CLOSE, 0, 0); printf("%d checks, %d failures\n", checks, fails); fflush(stdout); ExitProcess(c); }
// 標題更新是非同步的：最多等 2 秒讓它到達預期值
#undef EQ
#define EQ(a, b) do { checks++; std::wstring y = b, x = a; DWORD t0 = GetTickCount(); while (x != y && GetTickCount() - t0 < 2000) { Sleep(20); x = a; } if (x == y && GetTickCount() - t0 > 60) printf("  (line %d settled after %lu ms)\n", __LINE__, GetTickCount() - t0); if (x != y) { fails++; printf("FAIL line %d: got [%s] want [%s]\n", __LINE__, U(x).c_str(), U(y).c_str()); } } while (0)
static void Send(int vk, bool shift = false, bool ctrl = false) {
  if (g_userInput) { puts("ABORT: user input detected"); fails++; Done(6); }
  if (GetForegroundWindow() != W) { puts("ABORT: target lost foreground"); fails++; Done(4); }
  SendStroke({vk, shift, ctrl}); Sleep(40);
}
static void Type(const char* s) { for (; *s; s++) { const Stroke k = KeyOf(*s); Send(k.vk, k.shift, k.ctrl); } }
static HWND Cand() { HWND h = FindWindowW(L"ChuanyeCandidateWindow", nullptr); return h && IsWindowVisible(h) ? h : nullptr; }
int wmain(int argc, wchar_t** argv) {
  if (argc < 2) return 2; CoInitialize(nullptr); SetProcessDPIAware(); WaitIdleAndGuard();
  if (FAILED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER, IID_ITfInputProcessorProfileMgr, pm.vout())) || FAILED(pm->GetActiveProfile(GUID_TFCAT_TIP_KEYBOARD, &old))) return 2;
  STARTUPINFOW si = {}; si.cb = sizeof si; PROCESS_INFORMATION pi; std::wstring cmd = argv[1]; if (!CreateProcessW(nullptr, cmd.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi)) { printf("launch failed %lu\n", GetLastError()); return 2; }
  for (int i = 0; i < 150 && !W; i++) { Sleep(100); EnumWindows(Find, 0); } if (!W) { puts("no window"); return 2; }
  Sleep(1200); BringToFront(W);
  HRESULT h = pm->ActivateProfile(1, kLangId, CLSID_Chuanye, GUID_ChuanyeProfile, nullptr, 0x20000000 /*FORSESSION*/); printf("activate 0x%08lx\n", h); Sleep(1000);
  Type("su3cl3g4ru,4"); Send(VK_RETURN); Sleep(150); EQ(Text(), L"你好世界");
  Type("<w8 "); Send(VK_DOWN); Sleep(150); HWND c = Cand(); OK(c); if (c) { RECT r, w; GetWindowRect(c, &r); GetWindowRect(W, &w); printf("cand %ld,%ld in window %ld,%ld-%ld,%ld\n", r.left, r.top, w.left, w.top, w.right, w.bottom); OK(r.left > w.left && r.left < w.right && r.top > w.top && r.top < w.bottom); }
  Send('2'); Type("ru4vu,3"); Send(VK_RETURN); Sleep(150); std::wstring t = Text(); OK(t.size() == 8 && t.substr(0, 5) == L"你好世界，"); printf("%s\n", U(t).c_str());
  Send(VK_BACK); Sleep(100); EQ(Text(), t.substr(0, 7)); Send(VK_SHIFT); Sleep(100); Type("ab"); Sleep(100); EQ(Text(), t.substr(0, 7) + L"ab"); Send(VK_SHIFT); Sleep(100); Type("su3"); Send(VK_RETURN); Sleep(150); EQ(Text(), t.substr(0, 7) + L"ab你");
  // 統一的測試字串；先全選刪除
  { auto send = [](Stroke k) { Send(k.vk, k.shift, k.ctrl); }; auto toggle = [] { Sleep(100); Send(VK_SHIFT); Sleep(100); }; auto clear = [] { Send('A', false, true); Send(VK_BACK); Sleep(150); EQ(Text(), L""); };
    clear(); TypeChinese(send, toggle); EQ(Text(), kChinese); clear(); TypeEnglish(send, toggle); EQ(Text(), kEnglish); }
  Done(fails != 0);
}
