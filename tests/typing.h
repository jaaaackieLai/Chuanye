// 統一的測試字串：test_tip、test_live 和 test_apps 都用這兩段，打出來要一字不差
#pragma once
#include <windows.h>
#include <string>
inline const wchar_t* const kChinese = L"你好世界，我要 test 你的能力，。<>?:\"[]\\{}|()_+=*&^%$#@!！~";
inline const wchar_t* const kEnglish = L"I want to test your ability. `~1234567890!@#$%^&*()-=_+[]\\{}|;':\",./<>?";
// ch 是英文模式下這個鍵的字元；中文模式為 0
struct Stroke { int vk; bool shift = false, ctrl = false, alt = false; char ch = 0; };
inline Stroke StrokeOf(char c) {   // 美式鍵盤
  if (c >= 'a' && c <= 'z') return {c - 32};
  if (c >= 'A' && c <= 'Z') return {c, true};
  static const char plain[] = "`1234567890-=[]\\;',./ ", shifted[] = "~!@#$%^&*()_+{}|:\"<>?";
  static const int vk[] = {VK_OEM_3, '1', '2', '3', '4', '5', '6', '7', '8', '9', '0', VK_OEM_MINUS, VK_OEM_PLUS, VK_OEM_4, VK_OEM_6, VK_OEM_5, VK_OEM_1, VK_OEM_7, VK_OEM_COMMA, VK_OEM_PERIOD, VK_OEM_2, VK_SPACE};
  for (int i = 0; plain[i]; i++) if (plain[i] == c) return {vk[i]};
  for (int i = 0; shifted[i]; i++) if (shifted[i] == c) return {vk[i], true};
  return {0};
}
// 測試裡的按鍵字串：< 是 Ctrl + 逗號，其他和鍵盤相同
inline Stroke KeyOf(char c) { return c == '<' ? Stroke{VK_OEM_COMMA, false, true} : StrokeOf(c); }
// 用 SendInput 送一個真實按鍵。送之前要自己確認前景視窗和使用者輸入
inline void SendStroke(Stroke k) {
  INPUT in[6] = {}; int n = 0; auto add = [&](int v, DWORD f) { in[n].type = INPUT_KEYBOARD; in[n].ki.wVk = (WORD)v; in[n].ki.wScan = (WORD)MapVirtualKeyW(v, 0); in[n++].ki.dwFlags = f; };
  if (k.ctrl) add(VK_CONTROL, 0);
  if (k.shift) add(VK_SHIFT, 0);
  add(k.vk, 0); add(k.vk, KEYEVENTF_KEYUP);
  if (k.shift) add(VK_SHIFT, KEYEVENTF_KEYUP);
  if (k.ctrl) add(VK_CONTROL, KEYEVENTF_KEYUP);
  SendInput(n, in, sizeof(INPUT));
}
// 從中文模式開始，結束時也是中文模式。send(Stroke) 送一個鍵，toggle() 單按 Shift 切換中英模式
template <class S, class T> void TypeChinese(S send, T toggle) {
  auto keys = [&](const char* s) { for (; *s; s++) send(StrokeOf(*s)); };
  const Stroke comma = {VK_OEM_COMMA, false, true}, period = {VK_OEM_PERIOD, false, true}, mark = {'1', true, true};
  keys("su3cl3g4ru,4"); send(comma); keys("ji3ul4");
  toggle(); for (char c : std::string(" test ")) { Stroke k = StrokeOf(c); k.ch = c; send(k); } toggle();
  keys("su32k7s/6xu4"); send(comma); send(period); keys("<>?:\"[]\\{}|()_+=*&^%$#@!"); send(mark); keys("~"); send({VK_RETURN});
}
template <class S, class T> void TypeEnglish(S send, T toggle) {
  toggle(); for (const wchar_t* s = kEnglish; *s; s++) { Stroke k = StrokeOf((char)*s); k.ch = (char)*s; send(k); } toggle();
}
