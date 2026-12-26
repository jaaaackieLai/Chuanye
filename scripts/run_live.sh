#!/bin/bash
# 實機測試的說明在 tests/run.py
cd "$(dirname "$0")/.." && exec python tests/run.py live
