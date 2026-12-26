// 實機測試的保護：使用者正在操作電腦時不開始；測試途中偵測到真人按鍵或滑鼠就中止，避免互相干擾。
#pragma once
#include <windows.h>
#include <atomic>
#include <cstdio>
inline std::atomic<bool> g_userInput{false};
inline LRESULT CALLBACK GuardKey(int n, WPARAM w, LPARAM l) { if (n == HC_ACTION && !(((KBDLLHOOKSTRUCT*)l)->flags & LLKHF_INJECTED)) g_userInput = true; return CallNextHookEx(nullptr, n, w, l); }
inline LRESULT CALLBACK GuardMouse(int n, WPARAM w, LPARAM l) { if (n == HC_ACTION && w != WM_MOUSEMOVE && !(((MSLLHOOKSTRUCT*)l)->flags & LLMHF_INJECTED)) g_userInput = true; return CallNextHookEx(nullptr, n, w, l); }
inline DWORD WINAPI GuardThread(void*) {   // 掛鉤需要自己的訊息迴圈，否則會拖慢整個系統的輸入
  SetWindowsHookExW(WH_KEYBOARD_LL, GuardKey, GetModuleHandleW(nullptr), 0); SetWindowsHookExW(WH_MOUSE_LL, GuardMouse, GetModuleHandleW(nullptr), 0);
  MSG m; while (GetMessageW(&m, nullptr, 0, 0) > 0) DispatchMessageW(&m);
  return 0;
}
// Windows 只讓「最後收到輸入」的程式把視窗帶到前景；先送一個無作用的按鍵取得資格
// 例外是開始／搜尋面板：它開著時誰都搶不到前景，先用 Esc 關掉（只在前景確實是它時才送）
inline void DismissSearchPanel() {
  for (int i = 0; i < 2; i++) {
    const HWND f = GetForegroundWindow(); wchar_t c[64] = L"", p[MAX_PATH] = L""; DWORD pid = 0, n = MAX_PATH; GetClassNameW(f, c, 64); GetWindowThreadProcessId(f, &pid);
    if (HANDLE h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)) { QueryFullProcessImageNameW(h, 0, p, &n); CloseHandle(h); }
    if (wcscmp(c, L"Windows.UI.Core.CoreWindow") || (!wcsstr(p, L"SearchHost.exe") && !wcsstr(p, L"StartMenuExperienceHost.exe"))) return;
    puts("closing Start/Search panel"); INPUT in[2] = {}; for (auto& x : in) { x.type = INPUT_KEYBOARD; x.ki.wVk = VK_ESCAPE; x.ki.wScan = 1; } in[1].ki.dwFlags = KEYEVENTF_KEYUP;
    SendInput(2, in, sizeof(INPUT)); Sleep(600);
  }
}
inline bool BringToFront(HWND w) {
  DismissSearchPanel();
  for (int i = 0; i < 10 && GetForegroundWindow() != w; i++) {
    INPUT in[2] = {}; for (auto& x : in) { x.type = INPUT_KEYBOARD; x.ki.wVk = VK_MENU; } in[1].ki.dwFlags = KEYEVENTF_KEYUP;
    SendInput(2, in, sizeof(INPUT)); SetForegroundWindow(w); Sleep(150);
  }
  if (GetForegroundWindow() == w) return true;
  wchar_t c[64] = L"?"; GetClassNameW(GetForegroundWindow(), c, 64); printf("cannot take foreground; current class: %ls\n", c); return false;
}
// 背景測試：讓 edit 取得這個執行緒的焦點，但視窗不能在前景，否則使用者打的字會進到測試視窗。
// 剛啟動的程式有權取得前景，所以 SetFocus 會順便把視窗帶到前景；這時把前景還給 before，再設一次焦點
inline bool FocusBehind(HWND w, HWND edit, HWND before) {
  auto pump = [](DWORD ms) { const DWORD t = GetTickCount(); MSG m; do { while (PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); } Sleep(5); } while (GetTickCount() - t < ms); };
  SetWindowPos(w, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
  for (int i = 0; i < 10; i++) {
    SetFocus(edit); pump(100);
    if (GetForegroundWindow() != w) { if (GetFocus() == edit) return true; continue; }
    SetForegroundWindow(before && before != w ? before : GetShellWindow()); pump(50);
  }
  puts("cannot stay in the background"); return false;
}
// 畫面鎖定時，按鍵會送到鎖定畫面而不是測試視窗，所以一個按鍵都不能送
inline bool ScreenLocked() {
  wchar_t p[MAX_PATH] = L""; DWORD pid = 0, n = MAX_PATH; const HWND f = GetForegroundWindow(); if (!f) return true; GetWindowThreadProcessId(f, &pid);
  if (HANDLE h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)) { QueryFullProcessImageNameW(h, 0, p, &n); CloseHandle(h); }
  return wcsstr(p, L"LockApp.exe") || wcsstr(p, L"LogonUI.exe");
}
// 等到使用者閒置 idleMs；最多等 maxMs，等不到就結束（代碼 5）
// 畫面鎖定時不能測試，也不算通過（代碼 7）
inline void WaitIdleAndGuard(DWORD idleMs = 10000, DWORD maxMs = 80000) {
  if (ScreenLocked()) { puts("NOT RUN: the screen is locked"); fflush(stdout); ExitProcess(7); }
  const DWORD t0 = GetTickCount();
  for (;;) {
    LASTINPUTINFO i = {sizeof i, 0}; GetLastInputInfo(&i);
    if (GetTickCount() - i.dwTime >= idleMs) break;
    if (GetTickCount() - t0 > maxMs) { puts("SKIP: user is active"); fflush(stdout); ExitProcess(5); }
    Sleep(200);
  }
  CloseHandle(CreateThread(nullptr, 0, GuardThread, nullptr, 0, nullptr)); Sleep(100);
}
