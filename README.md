# cc-switch Model Tester

批量测试 [cc-switch](https://github.com/farion1231/cc-switch) 管理的 LLM API 供应商/模型是否真正可用，覆盖 **Claude Code / Codex / Pi agent** 三类应用。

不是简单 ping 一下接口，而是按各应用的真实协议发送完整对话请求，并根据响应内容判定真实可用性。

## 功能亮点

- **统一目录**：只读加载 cc-switch 数据库，三标签页管理所有供应商与模型
- **跨客户端复制供应商**（验证分支通过构建，待合并）：右键一个供应商，分别编辑另外一端或两端的配置。仅支持 schema 31；确认后先备份，再一次性新增，不切换当前供应商
- **四协议适配**：Anthropic / OpenAI Chat / OpenAI Responses / Gemini Native，均支持流式与非流式
- **真实判定**：HTTP 200 不等于可用——空响应、错误对象、负面关键词、解析失败都会被识别为失败
- **智能去重**：完全相同的测试目标自动合并，发送前预览去重明细
- **两级并发控制**：全局并发 + 单供应商并发，失败不自动重试
- **模型级禁用**：既保留站点级禁用，也可单独排除模型；站点禁用优先级更高。全选/反选仅操作站点启用且模型未禁用的项目，部分禁用时选择框显示半选状态
- **测试结果**随客户端切换，显示该客户端最近 15 分钟内结束的最后一轮，无记录时显示空表。结果支持排序、筛选和右键复制客户端模型全称，横向滚动条固定在结果区底部
- **站点余额**每轮按站点查询一次，金额固定显示两位小数并右对齐，查不到时留空
- **测试历史**按应用分类，自动保留最近 15 分钟。明细可按列排序，API Key 只显示末 4 位
- **自定义设置**支持浅色、深色和跟随系统三种主题，也可管理测试提示词和负面规则
- **本地隐私**方面，设置和历史保存在本机。应用不发送遥测，日志、历史和错误提示中的密钥会脱敏

## 下载使用（Windows 10/11）

下载 `cc-switch-model-tester.exe` 后双击即可运行，无需安装。[下载 Windows 便携版](https://github.com/martin-songzy/cc-switch-model-tester/releases/download/continuous/cc-switch-model-tester.exe) · [查看发布记录](https://github.com/martin-songzy/cc-switch-model-tester/releases/tag/continuous)

前置要求：已配置 CC Switch 3.19.x 至 4.0.52（已验证 SQLite schema 16～31），默认数据库在 `~/.cc-switch/cc-switch.db`。

详细使用说明（界面、参数、结果类别、常见问题、安全说明）见 **[使用手册](cc-switch-model-tester/README.md)**。

## 仓库结构

```
├── DevelopmentPlan.md            开发计划（里程碑 / 验收标准）
├── Requirement.md                需求文档
├── cc-switch-model-tester/       应用源码
│   ├── README.md                 使用手册
│   ├── src/                      前端（Svelte 5）
│   ├── src-tauri/                后端（Rust + Tauri 2）
│   ├── src-tauri/tests/          脱敏测试样本与集成测试
│   └── docs/acceptance.md        历史验收清单与近期发布验证
└── .github/workflows/build.yml   云端检查、编译与发布
```

## 开发

### 云端编译与验证（推荐，无需本地 Rust）

编译、类型检查和 Rust 测试都在 GitHub Actions 上完成（见 `.github/workflows/build.yml`），本地没有 Rust 工具链也能改代码：

1. 改动推到 `master`（或新建分支提 PR，注意 PR 不会自动触发构建），Actions 自动运行：`npm run check` → `npm run build` → `cargo test --locked` → 编译便携版 exe。
2. 只验证、不发布时，在 [Actions 页面](https://github.com/martin-songzy/cc-switch-model-tester/actions/workflows/build.yml) 点「Run workflow」，选择已推送的非 `master` 验证分支。选择 `master` 则成功后会更新预发布。
3. 构建成功后，`master` 的产物会自动更新到 [continuous 预发布](https://github.com/martin-songzy/cc-switch-model-tester/releases/tag/continuous)，下载链接：[cc-switch-model-tester.exe](https://github.com/martin-songzy/cc-switch-model-tester/releases/download/continuous/cc-switch-model-tester.exe)。
4. 编译或测试失败时，在 Actions 运行记录里点开失败的 step 看日志；本地无 Rust 改完后不必自己跑 `cargo test`，看云端结果即可。
5. 要出正式版，打 `v*` 标签推送，Actions 会创建正式 Release。

### 本地命令（可选，已装 Node 20 + Rust stable 时）

```powershell
cd cc-switch-model-tester

npm ci
npm run check                         # 前端类型检查
npm run build                         # 生成 Rust 测试需要的前端资源
Push-Location src-tauri
cargo test --locked                   # 后端全量测试
Pop-Location
npm run tauri build -- --no-bundle    # 本地构建便携版
node tools/scan-secrets.mjs           # Key 泄露扫描
```

技术栈：Tauri 2 + Rust + Svelte 5。

## 安全设计

- 目录、测试和复制预览对 cc-switch 数据库只读。仅确认复制时允许新增供应商和候选端点，不改客户端配置文件
- 复制预览不返回密钥、脚本或配置原文。目标记录和同目录的完整数据库备份可能包含明文凭据，请妥善保管
- 日志、错误提示中的密钥与 URL 参数自动脱敏；`tools/scan-secrets.mjs` 可对产物/日志/数据库做泄露扫描
- 仓库内测试样本（fixtures）全部使用脱敏假数据
