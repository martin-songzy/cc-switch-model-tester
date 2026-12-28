# 当前状态

目标：在 Claude Code、Codex 和 Pi 间复制单个供应商到一个或两个目标。实现及云端验证均已完成。

- 功能代码提交 `53df09c` 已通过 [GitHub Actions run 52338683840](https://github.com/martin-songzy/cc-switch-model-tester/actions/runs/52338683840)：`cargo test --locked` 147 项通过，Windows 便携版 EXE 构建成功；验证分支的发布步骤跳过。
- 本地前端检查、浏览器模拟交互、临时 SQLite 备份与回滚测试及改动文件密钥扫描均通过。未访问真实 CC Switch 数据库。
- 仓库 `master` 的 push 工作流会在代码推送后更新 `continuous` 预发布。
