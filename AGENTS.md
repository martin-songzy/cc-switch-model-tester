# cc-switch Model Tester

Tauri 2 / Rust + Svelte 5 的 Windows 模型测试工具，应用位于 `cc-switch-model-tester/`。

- [仓库说明](README.md) · [使用手册](cc-switch-model-tester/README.md) · [开发计划](DevelopmentPlan.md) · [验收记录](cc-switch-model-tester/docs/acceptance.md) · [当前状态](docs/status.md)
- 使用隔离库与脱敏样本测试，禁止用实际用户数据库验证写入。测试及预览只读；仅确认复制可备份并新增，不写 live 配置。
- 编译使用 [GitHub Actions](.github/workflows/build.yml)。`master` 构建会更新预发布，验证请手动指定非发布分支。
