# Dwall 代码审查（2026-12-17）

审查范围：整个仓库（守护进程 `crates/dwall`、设置后端 `crates/dwall-settings`、SolidJS 前端 `src/`、
`crates/logging`、`crates/time`、构建与 CI）。方法：五路并行只读评审（守护进程核心 / 设置后端 / 前端 /
平台层与基础设施 / 测试覆盖），随后由主评审逐条复核关键结论（含空 `solar.json` 校验、电池色板路径、
更新源选择、日志轮转、`HRESULT::from_nt`、Solid `onCleanup` 语义）。审查过程未修改任何源文件，
本文档是唯一新增文件。

## 0. 实测基线

以下数字是 2026-12-17 当日、提交 `d51db1f` 的快照；后续合并会改变测试数、文件数与 key 数，复核时以该提交为准。

| 项 | 结果 |
| --- | --- |
| `cargo clippy`（debug / release / 发布特性 `build-script,log-max-level-info` 三档，均 `-D warnings`） | exit 0；仅 Cargo 自身的 `unused field authors` 警告（见 L18） |
| `cargo test -p dwall --all-features` | 369 passed（lib 342 + bin 14 + 集成 13） |
| `cargo test -p dwall-settings --bins` | 238 passed |
| `cargo test -p logging -p time` | 20 + 95 passed |
| `bun run test` | 179 passed / 28 files |
| `bun run check` | 干净（tsgo + biome，413 files） |
| `target/release/dwall.exe` | 694,784 B（约 678 KiB） |
| `target/release/dwall-settings.exe` | 4,404,224 B（约 4.2 MiB） |
| Rust 测试 | 722 passed / 0 failed（四个 crate 合计） |
| i18n | 六语言各 210 个叶子键，键集完全一致 |

上一轮（`docs/code-review-2026-10-22.md`）的高风险项已复核为已修复：全应用 `ErrorBoundary`、
`applyWallpaperModeNow` 只写 `wallpaper_mode`、目录移动失败有 toast、归档加固（ADS / 设备名 / 大小写冲突 /
流式字节上限）、缩略图锁表有界、`reduced-motion` 基础块、i18n 语言归一化、日志运行时轮转。本轮不再重复。

## 1. 结论摘要

整体工程质量仍然很高：纯函数核心（太阳 / 时间 / 配色 / 帧匹配）测试密度大，注释解释"为什么"，
内存与体积确实是一等约束。本轮问题集中在四处：**少数跨模块状态机不一致**（电池色板 vs 手动切换、
位置源切换、目录移动）、**异步命令里的阻塞 IO**、**失败路径的日志噪声与敏感 URL**、以及**长文件的职责重叠**。

| # | 级别 | 位置 | 问题 |
| --- | --- | --- | --- |
| H1 | 高 | `crates/dwall/src/color_scheme.rs:642` | 电池壁纸周期会覆盖用户刚做的深浅色切换，且不记录 pause |
| H2 | 高 | `src/store/settings.store.ts:164` | 位置源切换把手动坐标重置为 `0/0/875`，保存后不可恢复 |
| H3 | 高 | `src/store/settings.store.ts:388` | 主题目录移动无并发保护，可同时触发两次移动并留下重复主题树 |
| H4 | 高 | `crates/dwall/src/theme_engine.rs:444` | 任一主题不可读会让整条"下一帧调度"静默失效（影响所有显示器） |
| H5 | 中高 | `crates/dwall-settings/src/theme/downloader.rs:263` | 镜像 URL（可能含 token）经 `reqwest::Error` 显示串写入日志与 UI |
| M1 | 中 | `crates/dwall/src/theme.rs:271` + `theme_engine.rs:638` | 单个主题损坏时每周期双写 error+warn，无节流（15 s 间隔约 1.1 万行/天/显示器） |
| M2 | 中 | `crates/dwall/src/theme.rs:268` | `solar.json` 为 `[]` 能通过 `ThemeValidator`，运行期每周期失败；manifest 路径却会拒绝 |
| M3 | 中 | `crates/logging/src/lib.rs:217` | 启动轮转失败（日志被查看器/杀软占用）会让守护进程直接以 FATAL 退出 |
| M4 | 中 | `crates/dwall/src/platform/windows/color_scheme.rs:69` | 缺少 `AppsUseLightTheme` 时每周期失败并进入 5 分钟退避，写路径恰好被 `?` 拦住 |
| M5 | 中 | `crates/dwall-settings/src/update.rs:73` | 已选镜像但模板为空时，`Asia/Shanghai` 机器改走 GitHub |
| M6 | 中 | `crates/dwall-settings/src/commands/system.rs:151` | 更新器自建 client 未设超时，检查可永久 pending |
| M7 | 中 | `crates/dwall-settings/src/theme/downloader.rs:177` | `verify_staged_theme` 等同步文件遍历跑在 async worker 上 |
| M8 | 中 | `crates/dwall-settings/src/theme/downloader.rs:343` | 崩溃残留的 `.zip` / `.staging` / `.old` 无人回收；含 `solar.json` 的 `.staging` 会进随机池 |
| M9 | 中 | `src/stage/ThemeDownload.tsx:30` | 另一主题下载中时按钮仍可点，点了静默无效 |
| M10 | 中 | `src/stage/SunPathPanel.tsx:47` | 日轨只按位置源取一次，窗口跨午夜后仍画昨天的弧线 |

低风险与打磨项见正文 L 系列（共 24 条）。

## 2. 功能实现

### 2.1 守护进程（`crates/dwall`）

- **H1 电池壁纸周期与手动切换冲突**（`color_scheme.rs:642-659`）：`apply_battery_scheme` 只检查 `pause_in_force`，
  不读取当前色板、也不调用 `someone_else_changed`；而同文件的 `update_color_scheme_with_power`（`:504-527`）
  明确写着"手动变更优先于电池覆盖，并记录一小时停战"。触发条件：`battery_wallpaper` + `dark_on_battery` +
  `auto_detect_color_scheme` 且处于电池供电。后果：用户切到浅色后，下一个周期（默认 15 s）被翻回深色，
  没有 pause 文件、没有日志、设置窗口也不会显示"已暂停"。这是本轮最像"用户可见 bug"的一条。
  建议：在 `apply_battery_scheme` 里复用 `current_scheme()` + `someone_else_changed()`，与 AC 路径共用同一判定。
- **H4 调度探测的单点失败**（`theme_engine.rs:444-453`）：`resolve_probe_targets` 把每个主题的 `load_cached_theme_data(..).ok()`
  收集进 `Option<Vec<_>>`，任一 `None` 就让 `next_event_within` 返回 `None`；`next_wait` 随后静默退回配置间隔。
  后果：双屏中一块屏的主题目录被删，另一块屏的帧切换退回配置的 `interval`（默认 15 s），而且没有任何日志。
  建议：`filter_map` 掉不可读目标并 `debug!` 记录，只有全部失败时才返回 `None`。
- **M2 空帧集通过校验**（`theme.rs:268-303` + `:509-523`）：`read_solar_json` 接受 `[]`，`validate_theme_image_files`
  对空索引切片 `all()` 恒真，于是 `ThemeValidator::validate` 判为合法；而 `theme_manifest.rs:159` 的 manifest 路径
  会返回 `NoSolarFrames`。现有测试 `validator_rejects_a_theme_without_frames`（`theme.rs:851`）只覆盖"文件不存在"，
  没有覆盖"文件存在但为空数组"。后果：下载/自定义主题能装上，之后每周期报 `expected 0, found 0`。
- **M1 失败日志噪声**：`read_solar_json` 在缺文件/读失败/解析失败三处 `error!`，`apply_monitor_targets` 再 `warn!` 一次；
  部分失败不触发退避（`process_theme_cycle_at` 只在"全部显示器失败"时返回 `Err`），所以 15 s 一条、两条地重复。
  建议：按 `empty_cycle_reported` 的模式，对"同一错误文本"只报一次，重复降为 `debug!`。
- **L6 首跑自触发配置变化**（`daemon.rs:356-358`）：基线 stamp 在 `load_config` 之前取，而 `load_config` 会写默认文件，
  于是首轮 `has_changed()` 为真：多建一次引擎（COM 壁纸管理器 + 显示器枚举），并写一行"Configuration file change detected"。
- **L8 读目录失败静默**（`daemon.rs:715-717`）：`let Ok(entries) = read_dir(..) else { continue }` 让随机模式的
  "没有主题"提示无法区分"目录不存在"和"目录拒绝访问"。建议 `warn!` 带目录与错误。
- **正面确认**：失败退避阶梯、位置不可用才停止、随机抽取的持久化/放弃/回退、显示器目标排序、锁屏首个成功主题、
  恢复后强制重刷锁屏、太阳与时间数学（proptest + 24 h 样本）、帧匹配的 `1 - cos` 度量（与暴力真角扫描对照）均正确。

### 2.2 设置后端（`crates/dwall-settings`）

- **M5 空镜像模板**（`update.rs:69-81`）：`if network.is_some() { return Github }` 把"镜像已选、尚未填写"
  （`Network::GitHubMirrorTemplate("")`，`config.rs:279-285` 明确说这是合法状态并回落到直连）误判为"用户已配置到 GitHub 的通路"。
  后果与 AGENTS.md 的 GitCode 规则不一致。建议只把"非空模板"或 SOCKS5 视为 GitHub 通路。
- **M6 更新检查无超时**（`commands/system.rs:151-158`）：全 crate 没有 `.timeout(`；`tauri-plugin-updater` 2.14.1
  只在显式设置时才加超时（`updater.rs:591`、`:849`）。握手成功但不再发送数据的代理会让 `check()` 永久挂起，
  前端 `status === "checking"` 又拒绝重试，控件永远停在"检查中"。建议 `builder.timeout(60s)` 并给 `Update.timeout` 赋值（慢链路也要能下完安装包，实现取 60 s）。
- **M7 阻塞 IO 在 async worker 上**：`downloader.rs:177` 的 `verify_staged_theme` → `ThemeValidator::validate_uncached`
  （同步 stat/parse 每个帧图），以及 `commands/theme.rs` 的 `validate_theme_cmd` / `get_customized_themes_cmd`。
  同一个 crate 在 `commands/catalog.rs:91`、`:284` 已经用 `spawn_blocking` 包了同类调用，属于不一致。
  后果：下载完成或打开设置页时，引擎状态、太阳面板等其它命令被一起拖住。
- **M8 崩溃残留**（`downloader.rs:343-358`）：`cleanup_stale_partials` 只匹配 `*.zip.tmp`；杀进程/断电会留下
  `<id>.zip`、`<id>.staging`（整棵已解压主题）、`<id>.old`。守护进程的 `list_available_themes` 只看
  `is_theme_directory`（有 `solar.json` 或 `theme.toml`），所以 `.staging` 可能以 "Big Sur.staging" 之名进入随机池。
  建议按扩展名同批回收，并对目录形态做一次启动清理。
- **L4 原子写失败遗留临时文件**（`crates/dwall/src/config.rs:805-821`）：`create/write_all/sync_all` 的 `?` 提前返回时
  不删除 `<name>.<pid>.<seq>.tmp`；只有 rename 失败分支清理。盘满/配额/ACL 场景下每次重试都多一个孤儿文件。
- **L10 配置内 theme id 未校验**（`commands/config.rs:24-27`）：只校验两个根目录，`wallpaper_mode` 里的 id
  原样落盘；守护进程随后 `themes_directory.join(id)`（`theme.rs:54`）——与本 crate 其它入口都调用 `validate_theme_id` 不一致。
- **L11 asset scope 只增不减**（`setup.rs:179-200`）：移动主题目录后旧的根仍然可通过 `asset:` 读取，直到重启。
  建议在允许新根前 `forbid_directory` 旧根。
- **L12 镜像回落无提示**（`network/mirror.rs:130-132`）：模板缺 `<owner>/<repo>/<asset>` 时直接返回 GitHub 原链，
  不记日志、UI 也看不出来（用户以为镜像生效）。建议一次性 `warn!`。
- **L13 取消不解压中断**（`downloader.rs:160-170`）：cancelled 标志只在传输前后与解压后检查，解压本身是单次
  `spawn_blocking`（最多 2 GiB / 16384 条目）。点取消后要等解压写完。
- **正面确认**：归档解压（zip-slip、ADS/设备名、大小写冲突、两层字节上限、符号链接跳过）、断点续传（206/416/If-Range/
  字节上限/取消）、发布通道选择（预发布只在本线内推进、稳定版优先）、安装包 URL 重建、HTTP client 的超时/信号量/
  运行时代理重建、`config_file` 互斥、缩略图单飞锁，均经过复核且正确。

### 2.3 前端与状态（`src/`）

- **H2 位置源切换丢坐标**（`settings.store.ts:151-168`）：`setPositionType` 重建整个 `position_source`，
  MANUAL 分支写死 `0/0/875`，AUTOMATIC 分支写死 `cache_minutes: 120`。切到自动时 `EngineSection.tsx:180`
  立刻保存，于是手动坐标连 `saved` 里也不再有；切回手动只是改草稿，之后任意一次整表保存（行内保存、`Ctrl+S`、
  任一带 `ok()` 的开关）都会把 0/0 写进 config.toml，`Discard` 也救不回来。建议保留上一份 MANUAL 变体并在切回时还原，
  同时保留用户选的 `cache_minutes`。
- **H3 目录移动可重入**（`settings.store.ts:388-444`）：`changeThemesDirectory` 不置 `saving`，
  `PathsSection.tsx:96` 的按钮只在 `saving` 时禁用。移动期间再点一次，两次移动从同一源目录并发执行：
  先完成者删除源目录，另一个在 `remove_dir_all(source)` 阶段失败，但它的副本已经改名到位，留下重复主题树，
  并把配置回滚成旧值（回滚移动也会失败）。建议加独立 `moving` 状态并在整个函数期间禁用按钮。
- **M9 下载按钮无全局门控**（`ThemeDownload.tsx:27-37` + `download.store.ts:54`）：组件只判断"当前主题是否在下载"，
  别的主题下载中时按钮照常可点，`downloadTheme` 直接 `return false`，无 toast、无进度、无状态变化。
  库里的 `ThemeDownloadButton` 有 `busy()` 门控，这里没有。
- **M10 日轨跨午夜不刷新**（`SunPathPanel.tsx:47-50`）：`createResource` 的源只有 `position_source`，
  时间戳在 fetcher 里取一次；窗口常开时，午夜后弧线仍是昨天的，而太阳标记（60 s 轮询）会与弧线错位。
  建议把本地日期并入资源键，或用 `visibilitychange` + 午夜定时器 `refetch`。
- **L14 固定模式应用丢弃随机池**（`settings.store.ts:331`）：`wallpaper_mode` 是 tagged union，写固定变体就丢掉 `pool`；
  同会话内还能重新保存，重开窗口后 `seedPool(null)` 会用"全部已安装主题"，用户精心挑过的池子静默失效。
  建议应用固定模式时提示，或在前端保留上一份非空池。
- **L15 选择器未 catch**（`EngineSection.tsx:74`、`PathsSection.tsx:48`）：`await pickImage()/pickDirectory()` 的拒绝
  无人观察（调用点是 `void fn()`），失败时按钮像失灵；`lib/external-action.ts` 正是为此存在。
- **L17 `onCleanup` 在 `await` 之后注册**（`App.tsx:26-29`）：`onMount(async () => { await getSystemLocale(); ... onCleanup(...) })`
  在挂起后已无 owner，Solid 会丢弃该清理函数（开发期还会打印警告）。生产环境根节点不卸载，但 dev 热更新会留下轮询定时器。
  建议把 `setInterval` + `onCleanup` 移到第一个 `await` 之前。
- **正面确认**：`config-write-queue` 的顺序与失败语义、`saveNow` 的先快照后 await、`applyWallpaperModeNow` 的乐观回滚、
  `engine.store.refresh` 的 `refreshSeq` 丢弃旧结果、下载/更新/应用的双提交门控、Dialog 的焦点捕获与 Tab 环绕、
  Select/Tabs/Switch 的键盘路径、Toaster 的 holdable timer、`useScrollLock` 的引用计数、i18n 的 `Intl.Locale` 归一化，
  均正确且有测试。

## 3. UI / 交互设计

设计语言是清楚的：侧栏（236 px）+ 单滚动工作区、"太阳仪器"式的恒暗日轨面板、太阳色作为唯一的强调色、
统一的 `focus-visible:ring-3` 焦点环、克制的状态点。键盘可达性整体到位（导航是 `<button>`、
`Ctrl+K` / `Ctrl+,` / `Alt+1..4`、Dialog 焦点陷阱与 Escape、Tabs 的 roving tabindex）。

- **L24 字号阶梯失控**：`src/**/*.tsx` 里有 24 种不同的 `text-[Npx]`、共 138 处；最小的是 7.5 / 8.5 / 9 px（9 处，
  多为图片角标与日轨刻度）。在 125% / 150% Windows 缩放下这些字会偏糊，低视力用户几乎无法阅读，
  而且没有统一的 type scale 可维护。建议收敛到 7-8 档 token（如 10/11/12/13/15/17/22/34），角标不低于 10 px。
- **L19 reduced-motion 覆盖不完整**（`src/styles/index.css:127-137`）：块内没有 `--animate-in` / `--animate-out`，
  注释却写着"进场动画也移除"；Select / Dialog / Toast 的 150 ms zoom+fade 仍在播放。加两行即可。
- **L20 硬编码文案**：`src/components/ui/dialog/DialogClose/DialogClose.tsx:39` 的 `aria-label="Close Dialog"` 是六个语言里唯一的英文残留，建议进 i18n。
- **L16 死代码**：`src/stage/StageColumn.tsx` 无导入者且 `col-stage` 样式已不存在；`src/components/ui/item/**`（33 个文件）
  无人引用；`ipc/config.ts:10 openConfigDir`、`store/settings-refresh.ts:16 reloadSettings`（真正的重试走 `store/bootstrap.ts:39`）
  无调用者；`engine.store` 的 stop 确认状态机（`pending`/`pendingTimer`）在 `EnginePanel` 改成对话框确认后已不可达（它还遮蔽了 i18n 的 `t`）；`start` 仍是启动入口。
  这些不会被 `bun run check` 发现（未使用导出不报错），建议删除或接线。
- **空态/错误态**：目录库的 `status: "error"` 分支只有 1 个前端测试；`catalog.store` 的失败路径若回归，
  用户会看到"空库 + 一条 toast"，没有就地重试。

## 4. 日志

优点依旧：分级宏 + key/value、发布特性下 `debug!`/`trace!` 被编译掉、5 MB × 6 文件轮转、失败不 panic、
UI 能回显守护进程最后一条错误、`ConfigFailureLog` / `empty_cycle_reported` 展示了正确的"每状态只报一次"模式。

- **M1 / M3 / H5** 见上：失败日志噪声、启动轮转失败即 FATAL、镜像 URL 泄漏。
- **M4 色板读取不对称**（`platform/windows/color_scheme.rs:67-78`）：`SystemUsesLightTheme` 缺失被容忍并记 `warn!`，
  `AppsUseLightTheme` 缺失却用 `?` 上抛；而 `set_color_scheme` 先调用 `current_schemes()`，于是"写入修复"永远走不到。
  结果：该配置下每个周期都失败、退避到 5 分钟，壁纸与色板全部停摆。建议缺省为 `Dark` 并让写路径修复。
- **L21 轮转后重开失败即静默**（`logging/src/lib.rs:144-146`）：`rotate` 先 `take()` 掉句柄，重开失败时 `slot` 保持 `None`，
  之后所有 `write_line` 都落空，且此时无法再记录日志。建议懒重开 + 重试计时。
- **L22 每行一次本地时间与一次 String 分配**（`logging/src/lib.rs:269`、`:347-366`）：release 下每行调用 `now_local()`
  并 `format!` 整行。守护进程日志量不大，可接受；若要做热点优化，可缓存 UTC 偏移 60 s（`time` crate 已如此）并对文件输出直接 `write!`。
- **L23 运行时轮转的失败分支已正确处理**（`written` 不重置、60 s 重试），这里只作正面确认。

## 5. SRP 与模块边界

按能力组织目录、无分层目录、模块内 `pub(crate)` 收窄——这些约定被遵守，前端 store 的边界尤其清晰
（`settings` / `theme` / `fixed` / `random` / `catalog` / `download` / `update` / `engine` / `ui`，
写配置只有一个队列）。以下是可以再切一刀的地方：

**2026-12-22 更新：本节 6 项已完成，对应 PR #980–#985（见 §10 的表）；以下建议保留为历史记录。**

1. **`crates/dwall/src/theme.rs`（1561 行，含测试）承担五件事**：主题目录解析、数据读取与 LRU 缓存、校验、
   池过滤、随机选择（`SimpleRng` + `DailyRandomThemeSelector`）。建议拆成 `theme/load.rs`、`theme/validate.rs`、
   `theme/random.rs` 三个子模块（仍在 feature 目录内，不违反 AGENTS 的"按能力不按层"）。
2. **`theme_engine.rs`（2005 行，约 680 行非测试）** 同时是循环编排、显示器排序、锁屏选择与调度探测；
   调度部分与已有的 `schedule.rs` 是同一职责，可把 `next_event_within` / `output_at` / `resolve_probe_targets` 移过去。
3. **`config.rs`（1843 行）** 混合类型、默认值、迁移、校验、读写、watcher 与原子写；`ConfigWatcher` 可以独立成模块。
4. **`commands/system.rs`** 是杂物间：系统语言、自启动、定位权限、移动目录、更新检查、打开隐私设置。
   建议按域拆分（`commands/update.rs`、`commands/autostart.rs`），更新检查尤其值得独立，因为它同时持有版本选择与 HTTP 细节。
5. **`theme.rs` 的公开面过宽**：`DailyRandomThemeSelector`、`filter_themes_by_pool`、`is_theme_directory` 只被守护进程使用，
   `random_state::write`（`random_state.rs:69`）没有任何调用者；`filter_themes_by_pool` 的参数类型 `Option<&Vec<String>>`
   应为 `Option<&[String]>`。`ThemeError::MonitorWallpaperConfigurationMissing`（`theme.rs:31`）从不构造，
   属于会误导读者的死变体。AGENTS 要求公开 API 稳定，这些项越早收窄越好。
6. **重复的路由构造**：`update.rs:51` 的 `GITHUB_RELEASES_BASE` + `format!` 与 `mirror.rs:100-108` 的 `"/raw/"` 切分
   各自解析同一类 URL，建议合并为一处，避免"能否镜像"的判定出现第二套。

## 6. 内存、体积与性能

- **内存仍然是卖点**：守护进程单线程；`utils` 的定长 6 槽缓存；主题数据 LRU 上限 32（`theme.rs:75`）；
  显示器友好名缓存按已连接显示器收敛；缩略图锁表有界。本轮没有发现新的无界容器。
- **体积**：`dwall.exe` 678 KiB、`dwall-settings.exe` 4.2 MiB，与上一轮同量级；release profile 生效。
- **小分配**：`theme.rs:159-185` 的 LRU 在命中/插入时对 `PathBuf` 多克隆 2-3 次，`touch`/`remove` 对 `VecDeque` 线性扫描；
  容量 32，属可接受的小瑕疵，若要抠可改为单次 move + 索引表。
- **调度探测的 IO**：`resolve_probe_targets` 每次 `next_wait` 都会 `get_monitors()` 并对每个主题 `canonicalize` + `stat`；
  一次探测会评估数千个时刻，但主题只解析一次（有测试钉住）。这是正确的取舍。

## 7. 测试：现状与建议补充的用例

**现状**：722 个 Rust 测试 + 179 个 vitest 用例，4 个 `proptest` 模块、6 组 `insta` 快照，单元测试没有 `#[ignore]`；
CI 同时跑 fmt、debug/release clippy（含发布特性）、`--all-features`、settings bins、`bun run check/test/build:vite`。
这个密度下，**"再加覆盖率"没有意义，缺的是特定接缝上的钉子**。以下按风险排序，前四条是"很可能今天就会失败"的候选 bug 测试。

1. **电池周期尊重手动切换**（H1，预计失败）：`ControlledScheme::showing(Light)` → `apply_battery_scheme` 写入 Dark、
   `last_applied = Dark` → 用户改成 Light → 再跑一次，应保持 Light 且 `color_scheme_pause.json` 有 `External` 记录；
   现状会再次写 Dark 且无 pause。
2. **空帧集必须被拒绝**（M2，预计失败）：`solar.json` 内容为 `[]`，`ThemeValidator::validate` 应返回 `NoSolarFrames`；
   现状返回 `Ok`。顺带把 `validator_rejects_a_theme_without_frames` 改成同时覆盖"文件缺失"和"空数组"两种形态。
3. **pause 在时钟回拨后不得永久生效**（`color_scheme_pause.rs:58`，预计失败）：`for_seconds(t, 3600)` 后
   `is_active(t - 30*86400)` 应为 `false`；现状 `now < until` 恒真，自动切换会静默停摆。
4. **`ThemeApplier::apply` 写盘失败时不得先停守护进程**（`theme/applier.rs:22-55`，目前 0 测试）：把 `config.toml`
   设为只读，断言返回 `Err` 且 `stop_daemon` 未被调用（"先写后停"这条设计决定目前只由注释保证）。
5. **`config_file::lock()` 串行化**（`config_file.rs`，0 测试）：两线程分别执行 stop 的清空 RMW 与一次整表保存，
   最终文件应为后完成者的完整写入，不得交错。
6. **`path_samples` 的 145 点契约**（`commands/solar.rs`，0 测试）：抽成纯函数后断言 `len == 145`、首点 `t-43200`、
   末点 `t+43200`；`PATH_SAMPLE_SECONDS` 或 `0..=` 一改，前端日轨会缺一段而无人发现。
7. **目录移动重入**（H3）：在 `changeThemesDirectory` 进行中再次调用，应立即拒绝或排队，且不得产生第二棵主题树。
8. **下载按钮的全局门控**（M9）：已有主题下载中时，另一主题的 `downloadTheme` 返回 `false` 且按钮为 disabled（或给出提示）。
9. **`catalogStore.load` 失败态**：IPC 拒绝时 `status === "error"`、保留旧主题、只 toast 一次（现在只有 1 个用例）。
10. **`colorSchemePauseRemainingMinutes` 的取整**：90 s → 2、20 s → 1、过期 → 0、无 pause → 0（当前无测试）。
11. **CLI 退出码端到端**：`headless_cli.rs` 已覆盖 0/2/3/5；补"全部显示器失败 → 1"与"自动定位但系统定位关闭 → 6"。
12. **DST 日的午夜等待**：2026-03-29 / 10-25 的 23 h / 25 h 日期，要么让 `seconds_until_local_midnight` 按日历计算，
   要么用一个测试把"按 86400 s 计"钉成文档化行为（现状每年会有一天的日更晚一小时）。
13. **`RawConfig` 未知键**：拼错的 `intervall = 30` 目前被静默忽略；若加 `warn!`/拒绝，需要一个测试固定这个决定。
14. **`random_state` 的临时文件断言是空转的**（`random_state.rs:156`）：它断言 `random_selection.json.tmp` 不存在，
   而实际名字是 `random_selection.json.<pid>.<seq>.tmp`；建议改为 `read_dir` 扫描（`color_scheme_pause.rs:224` 已有正确写法）。
15. **测试卫生**：`solar.rs` 的 24 h `insta` 快照没有 oracle（126 行原始浮点，任何实现都被 `accept`），建议换成 3-4 条
   公开天文年历数值断言；`theme.rs:979`/`:1089` 的 `sleep(20ms)` 是无用等待（长度/来源已经变化），可直接删；
   `config.rs:1589` 的测试名写着 "a tenth" 而断言是 `/6.0`，注释引用的 `wallpaper::solar_distance` 已不存在。

## 8. 低风险与打磨项（L 系列）

- **L1** `platform/windows/color_scheme.rs:141-149`：`SendNotifyMessageW` 是异步投递，却把栈上 `Vec<u16>` 的指针作为 `lParam`；
  规范写法是静态宽字符串（`w!("ImmersiveColorSet")`）+ `SendMessageTimeoutW`。接收方可能在缓冲区释放后读取。
- **L2** `platform/windows/monitor.rs:245-249`：`find_device_by_path` 返回的是**接口**枚举索引，却传给 `SetupDiEnumDeviceInfo`
  （**设备**枚举）。一屏多接口或枚举顺序变化时，友好名会张冠李戴。`SetupDiGetDeviceInterfaceDetailW` 的 `DeviceInfoData`
  出参（`:351-357` 现在传 `None`）正是为此存在。
- **L3** `platform/windows/monitor.rs:119`：`HRESULT::from_nt(result)` 用于 Win32 错误码；`from_nt` 对非负值原样返回，
  于是 `ERROR_ACCESS_DENIED(5)` 变成 severity 0 的 `HRESULT(0x00000005)`，日志看起来像成功码。应 `from_win32`。
- **L5** `platform/windows/autostart.rs:38-45`：`command == expected.trim_matches('"')` 是死分支（路径里不可能有引号）；
  另外两路都是区分大小写的字节比较，注册表里的路径大小写不同就会显示"未启用"并反复重写。建议忽略大小写比较。
- **L7** `platform/windows/geolocation.rs:58`：`(duration.as_secs() as i64).saturating_mul(..)` 先回绕再饱和，
  `Duration::MAX` 会得到负 TimeSpan；注释声称饱和。应先 `i64::try_from`。
- **L9** `platform/windows/single_instance.rs:56`：`OpenMutexW` 失败一律当作"未运行"，包括 `ERROR_ACCESS_DENIED`；
  此时设置窗口会误判并可启动一个立即 FATAL 的副本。建议区分 `FILE_NOT_FOUND` 与其它错误并至少 `warn!`。
- **L18** `Cargo.toml:11`：`workspace.package.authors` 未被使用，cargo 每次构建都会告警；删除或让 crate 引用它。

## 9. 建议的修复批次

1. **用户可见的状态冲突**：H1（电池色板）、H2（坐标）、H3（目录移动）、H4（调度单点失败）、M9（下载按钮）。
2. **网络与异步**：H5（URL 脱敏）、M5（空模板）、M6（超时）、M7（spawn_blocking）。
3. **日志健康度**：M1（去重）、M3（启动轮转降级）、M4（色板缺省）、L21（重开重试）。
4. **数据与磁盘**：M2（空帧校验）、M8（残留回收）、L4（tmp 清理）、L10（theme id 校验）。
5. **结构**：`theme.rs` 拆分、`commands/system.rs` 拆分、公开面收窄（第 5 节）。
6. **测试**：按第 7 节 1-11 的顺序补，先补"预计失败"的四条。

## 10. 修复状态（2026-12-17 当日）

本轮的高风险与多数中风险项已由一个或多个 PR 修复。下表按**实际合并状态**记录，而不是"已提交"：

| PR | 状态 | 内容 |
| --- | --- | --- |
| #951 `fix/review-daemon` | 已合并（`04e5107`） | 守护进程与日志：电池色板先比对并记录 pause、调度探测逐项过滤、空帧集拒绝、失败日志去重、启动轮转降级、缺失 apps 值按 dark、下载残留不进入随机池、日志轮转重试（L21）、读目录告警、自启动大小写、TimeSpan 饱和 |
| #952 `fix/review-settings` | 已合并（`47e4a6c`） | 设置后端：更新器 60 s 超时、下载/解压残留回收、theme id 校验、镜像模板不可用提示、URL 脱敏 |
| #955 `fix/pause-read-clock` | 已合并（`c1d4665`） | pause 改为"读完文件后取时钟"，替代 #951 的分钟余量方案 |
| #956 `docs/isolated-review-rule` | 已合并（`feb9494`） | AGENTS.md：隔离审查、已有审查评论必须分析 |
| #957 `docs/fix-review-gate-wording` | 已合并（`196c831`） | 修正"工具会校验被审 head"的错误说法 |
| #953 `fix/review-frontend` | 已合并（`be93570`） | H2、H3、M9、M10、L15–L17、L19、L20、死代码 |
| #954 `docs/review-2026-12` | 已合并（`0708cb2`） | 本文档首版 |

- **已在 main 上核对**：电池色板先比对并记录 pause、调度探测逐项过滤、空帧集拒绝、失败日志去重、
  启动轮转降级、缺失 apps 值按 dark、空镜像模板、更新器超时、主题校验移出 async worker、
  下载残留按标记回收、URL 脱敏、配置内 theme id 校验。
- 前端项（H2、H3、M9、M10、L15–L17、L19、L20、死代码）随 #953 合并计为已修复。
- pause 时钟回拨的最终实现来自 #955，不在最初拆出的三个分支里；上一版"三个分支"的表述已作废。#955 把 pause 的判定改为"读完文件后取墙上时钟"，剩余量超过 `PAUSE_SECONDS` 就按时钟回拨清除（`color_scheme.rs` 的 `pause_in_force`）。

### 2026-12-22 更新：首轮未修复项的处置

首轮未修复项大部分已处置，剩余项见本节末尾；后续发现的目录移动问题也已修复。下表按实际合并记录：

| 项 | PR | 处置 |
| --- | --- | --- |
| L18 `authors` 告警 | #968 `12afee0` | 四个 crate 继承 `workspace.package.authors` |
| L9 单实例 `ERROR_ACCESS_DENIED` | #969 `18069d2` | `mutex_state()` 分类：访问被拒视为运行中，未知错误 `warn!` 后按运行中处理；分类函数有单测 |
| DST 日午夜等待 | #970 `c28a8ff` | 按本地日期等待（`wait_for_date_or_config_change`），注入时钟与单测；新增 `DateChanged` 唤醒原因 |
| L2 显示器接口索引 | #972 `6d4b19b` | `SetupDiGetDeviceInterfaceDetailW` 同时返回接口路径与所属设备信息，不再用接口枚举索引去查设备 |
| L11 asset scope 只增不减 | #973 `f0e668a` | 跟踪已放行/已禁止根；移走的旧根 `forbid_directory` 立即失效；移回用过的根或新旧根嵌套时重启重建 scope |
| L13 解压期间取消 | #975 `b7143b1` | 解压按条目与每 64 KiB 块检查取消标志，删除半成品并返回 `Cancelled`；中间 zip 与 staging 清理有测试 |
| L14 固定模式丢弃随机池 | #976 `f513ddf` | 最近一次非空池记入 WebView 存储，固定模式下恢复；`random` + `pool: null` 仍表示全部主题并清除记忆 |
| L24 字号阶梯 | #977 `64a2b39` | 八档 type scale（10/11/12/13/15/17/22/34），最小 10px；规则写入 `AGENTS.md` |
| RawConfig 未知键策略 | #978 `5a6e810` | 顶层未知键记 `warn!`（有界、只记键名）并按默认值继续加载，不拒绝；`--check-config` 用独立 stderr logger，不碰守护进程日志 |
| 目录移动总是失败（用户报告） | #974 `43ab423` | 空目标目录可以移入，非空目标明确报错且保留源，同路径为 no-op；失败写入 `error!` |
| §7 第 15 条：24 h 快照 oracle | #987 `8b842c0` | 删除裸 `insta` 快照，改用公开 solar-noon 值（`api.sunrise-sunset.org`）的 4 组断言：子午时刻 ±120 s、至日三角形高度 ±0.25°、子午方位角 ±0.25° |
| §7 第 15 条：`config.rs` 测试名/注释 | #988 `2b351d8` | 测试名与实测上限一致（1/8°）；注释改为实际度量与实测速率；顺带按进程隔离 daemon wait 测试的临时目录 |

另：§7 第 14 条（`random_state` 临时文件断言）与第 15 条（`theme.rs` 的无用等待、`config.rs` 的测试名与注释、24 h 快照 oracle）均已复核为已修复；后两项见上文状态表的最后两行。

### 第 5 节（结构）后续：已完成

| 项 | PR | 处置 |
| --- | --- | --- |
| 5.1 `theme.rs` 拆分 | #984 `e6dae8e` | `theme/{mod,load,validate,random}.rs`；公开路径不变 |
| 5.2 `theme_engine` 调度部分 | #985 `45568e2` | 探测逻辑移入 `schedule.rs`，`monitor_targets` 移到 `monitor.rs`，引擎保留薄委托 |
| 5.3 `ConfigWatcher` 独立 | #983 `b1c704a` | `config_watcher.rs`（含 `FileStamp`、`stamp_differs` 与测试） |
| 5.4 `commands/system.rs` 拆分 | #981 `c1a878d` | `commands/{autostart,update}.rs`，IPC 命令名不变 |
| 5.5 `theme.rs` 公开面收窄 | #980 `d4299fd` | 仅守护进程使用的项改 `pub(crate)`；删除无调用者的 `random_state::write` 与死变体；`Option<&[String]>` |
| 5.6 URL 路由合并 | #982 `ba282e8` | `GitHubUrl` 统一构造与解析；`latest` 别名渲染修复 |

**未修复（2026-12-22 复核后）**：无。首轮与后续发现的问题均已处置：第 5 节见上表，§7 第 15 条由 #987、#988 处置。
## 11. 复核过、确认无问题的部分（便于下轮不重复）

太阳位置与时间数学（J2000、时角、大气折射连续性、极昼/极夜/白夜、proptest 往返）；帧匹配度量与真角扫描一致；
调度二分的不变量与 `MIN_WAIT`；配置迁移与原子写；归档解压的全部攻击面；`network/client.rs` 的续传语义；
`update::select_release` 的通道规则；`async_operation` 无无限等待；`lazy.rs` 不 panic；单实例互斥的作用域；
`debug!` 参数在 `max-level-info` 下不求值；前端 `config-write-queue` 与焦点管理；i18n 六语言键集一致。

**2026-12-22 复核补充**：asset scope 的 forbid 语义、重启重建与 canonical/verbatim 路径比较（L11）；解压取消的清理路径与前端 `isCancellation` 兼容性（L13）；随机池在固定模式与窗口重开后的保留语义（L14）；八档字号在 124×72 缩略图、日照路径图与页面标题上的适配（L24）；未知键警告的日志边界（有界、只记键名）与 `--check-config` 不触碰守护进程日志（RawConfig）；空/非空目标目录的移动语义（#974）；接口路径到设备信息的解析（L2）；DST 日期滚动（#970）；单实例 mutex 的 access-denied 分类（L9）；太阳位置对公开 solar-noon 值的四组断言（§7 第 15 条，#987）；间隔测试的实测速率与措辞一致（#988）。
