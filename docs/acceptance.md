# Acceptance Cases / 验收用例

## P26 本地隔离回归 / Isolated local regression

从仓库根目录执行。Run from the repository root.

```sh
npm ci
npm run build
npm run test:p26
cd src-tauri
cargo check --locked
cargo test --locked acceptance_ -- --test-threads=1
cargo test --locked -- --test-threads=1
```

PowerShell 也可从根目录运行 `./scripts/run-acceptance.ps1` 执行 Rust 验收子集。The PowerShell script runs only the Rust acceptance subset.

## 中文

`tests/fixtures/p26.json` 中的 `api` 和 `worker` 各有 `dev`、`sit`。只使用虚构值。界面默认遮蔽敏感值，现有 SQLite、IDEA 快照和 YAML 仍保留原值。不要用日常配置替换样例。

| 场景 | 当前选中 | 检测激活 | IDEA `current.env` | 本步 Hook 分派次数 |
| --- | --- | --- | --- | --- |
| 先应用 `worker/dev`，再应用 `api/dev` | `api/dev` | `api/dev`、`worker/dev` | `api/dev`（表中省略值） | 1 |
| 选中 `api/sit` | `api/sit` | `api/dev`、`worker/dev` | 与上一步相同 | 0 |
| 应用 `api/sit` | `api/sit` | `api/sit`、`worker/dev` | `api/sit`（表中省略值） | 1 |
| 再次应用 `api/sit` | `api/sit` | `api/sit`、`worker/dev` | 内容不变，变更数为 0 | 0 |

表格只展示环境名，文件内容按样例原值断言。前端在 Node 20.19+ 或 Node 26 中通过模拟 IPC 点击真实页面控件，Vite 中间件禁用 WebSocket 监听。后端独立验证应用和检测，逐行比对 IDEA 快照中的变量，拒绝重复键和残留旧值。托盘测试检查最近两项的顺序、去重、菜单标签和重载，前端模拟托盘事件。YAML 导出后清空样例库，预览不写入，导入后比对 2 组、4 个环境、6 个变量及 Hook。

Rust 单元测试用临时目录和内存适配器，拦截系统读写、Shell 快照、变更通知与命令启动。真实后台队列在测试中改用内存分派器，只有应用返回后才释放等待中的 Hook，并在读取记录前等待线程结束。未验证原生托盘、实际系统持久化、外部命令执行或打包发布。单独设置 `HOME` 无法隔离原生应用。

## English

The shared fixture uses dummy values only. The UI masks sensitive inputs. SQLite, `current.env` and YAML keep their original values. Keep real configurations out of this suite.

- `npm run test:p26` renders `AppPage` in memory with mocked Tauri IPC and WebSockets disabled. The test supplies a temporary `navigator` only when missing, as on Node 20. Selecting `api/sit` leaves `api/dev` active. Apply sends one persistent request. A simulated tray event selects `worker/dev` without another apply.
- `acceptance_p26_preview_apply_detection_hooks_and_idea_snapshot` checks actual temporary SQLite and IDEA files and compares all assignment lines, including duplicates. Hook dispatch counts for initial dev, sit preview, sit apply and unchanged reapply are 1, 0, 1 and 0. The apply receipt has an empty `hook_results` list.
- `acceptance_p26_yaml_roundtrip_preserves_groups_variables_and_hooks` exports both groups, previews into an emptied fixture database and compares the restored config including hooks. `acceptance_export_import_roundtrip` covers selected-group export.
- `acceptance_p26_tray_recent_slots_and_labels_survive_reload` checks two-slot history, deduplication, menu labels and disk reload. `acceptance_windows_apply_and_detect` checks in-memory detection and the Windows capability hint on Windows only.

Rust unit tests use a temporary data directory per test. The in-memory adapter replaces persistent reads, writes, shell snapshots and OS change notifications. `acceptance_hooks_are_queued_without_blocking` uses the production queue with an in-memory dispatcher. A zero-capacity channel holds the hook until Apply returns. The test joins workers before reading their records. The timeout guards against deadlock and sets no latency target. Native tray interaction, `launchctl`, Windows registry updates, notification delivery and asynchronous shell execution remain unverified. These test doubles apply only to unit tests. Changing `HOME` alone cannot isolate the desktop app.

Windows and macOS bundle uploads remain a separate CI check. Windows 与 macOS 的打包产物上传由 CI 单独验收。
