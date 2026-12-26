// 測試程式共用的檢查，以及尋找自己的候選窗
#pragma once
#include <windows.h>
#include <cstdio>
#include <string>
inline int fails = 0, checks = 0;
inline std::string U(const std::wstring& s) { std::string b(s.size() * 3 + 1, 0); b.resize(WideCharToMultiByte(CP_UTF8, 0, s.c_str(), (int)s.size(), b.data(), (int)b.size(), 0, 0)); return b; }
#define OK(c) do { checks++; if (!(c)) { fails++; printf("FAIL line %d: %s\n", __LINE__, #c); } } while (0)
#define EQ(a, b) do { checks++; std::wstring x = a, y = b; if (x != y) { fails++; printf("FAIL line %d: got [%s] want [%s]\n", __LINE__, U(x).c_str(), U(y).c_str()); } } while (0)
// 這個執行緒顯示中的候選窗。32 位元的回呼要用 CALLBACK，不能用 lambda
inline BOOL CALLBACK FindCandidate(HWND w, LPARAM p) { wchar_t n[64]; GetClassNameW(w, n, 64); if (wcscmp(n, L"ChuanyeCandidateWindow") || !IsWindowVisible(w)) return TRUE; *(HWND*)p = w; return FALSE; }
inline HWND ShownCandidate() { HWND h = nullptr; EnumThreadWindows(GetCurrentThreadId(), FindCandidate, (LPARAM)&h); return h; }
