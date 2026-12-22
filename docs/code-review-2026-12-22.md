# Dwall 全面代码审查（2026-12-22）

> 审查对象：E:/Develpment/dwall/dwall，分支 main，HEAD 9d91cb2，版本 0.3.0-beta.9。
> 方式：完全重新审查，**没有把仓库里既有的 docs/code-review-*.md 作为输入**（检索文档内存口径时用 grep 扫过 docs/，返回值夹带既有报告片段，但未据此形成任何结论）。结论来自本次对源码的通读、对 release 二进制的实测，以及 8 个并行独立子审查的交叉验证。
> 范围：4 个 Rust crate（约 35k 行）、src/ 前端（15.9k 行）、脚本/CI/文档与配置。首次同时做了工具链全量验证、CLI 出口实测、daemon 内存实测、PE 结构与导入表解析。

---

## 0. 结论摘要

**总评：工程质量高，架构与内存纪律真实落实，不是文档口号。** 近 35k 行 Rust 生产代码里没有一个生产路径的 unwrap/expect/panic 出口；错误类型集中；注释普遍解释"为什么"；测试密度高（全仓约 750 个 #[test]，其中 crates/dwall 378 个）；全量 fmt/clippy（含发布特性组合）/test 与前端 check/test/build 全部通过。

本次独立审查发现 **12 项严重、约 50 项一般、约 25 项细节** 问题。它们几乎都不是"编译/测试能抓到"的类型，可归为五条主线：

1. **daemon 与设置端对共享状态的语义不一致。** 同一份 config.toml、同一个"停止引擎"动作、同一个 pool 语义，在两个二进制里以不同严格度和不同顺序解释，产生真实的数据丢失与功能失效路径（S-1、S-2，以及第 3 节里配置/路径校验不对称的几项）。
2. **"只报一次"的日志策略只落在了一个出口。** 锁屏、重试、电池、注册表、显示器枚举等路径仍每周期多条 warn/error，会把 5 MB × 6 份的日志预算冲掉——这恰是日志预算要保护的排障证据（S-3、S-6，以及 3.2/3.3/3.4 节里几处每周期重复的失败日志）。
3. **每周期重复工作仍在。** 同一主题目录一个周期解析 3 次、同一份注册表值读 2–3 次；是 CPU/IO 问题，且与 AGENTS.md「避免 per-cycle heap clones」直接相关（见 3.3、3.4 节与 8.4 节）。
4. **边界输入没有上限。** 主题文件大小与帧数完全不受限，是把 daemon 私有内存从 2 MB 推到几十/几百 MB 的现实路径；下载路径另有"future 被丢弃后残留无法回收"和"无标记删除"两个缺口（S-5、S-11、S-12）。
5. **前端有两处"Rust 唯一真相源"破口**（更新下载源规则被复刻且复刻错、Rust 常量在 TS 里散落硬编码），以及一处测试保真度缺陷：store 测试跑在 Solid 服务端构建上，界面响应性回归无法被发现（S-8、S-9）。

**没有 blocking 级问题**（默认配置下必然发生的崩溃、安全绕过或数据丢失）。最接近的是 S-2（停止引擎失败时丢主题映射）与 S-11（无标记删除），二者需附加失败或异常命名条件，故定严重而非阻断。

**daemon 内存结论（先给答案）**：在当前 **1.95 MB 私有字节**的静息基线下，**Rust 自有常驻堆只有约 2–4 KB（<0.5%）**，其余是 OS/DLL/COM/WinRT 已提交页。内存优化在代码层面已近地板：缓存容量、双份表示、Config 副本全是纸面收益（KB 级甚至字节级）。真正值得做的只有三件：**① 给主题文件加大小/帧数上限（最现实的一条能推到百 MB 的路径；配置文件也会被整体读入，但它是重载替换、不累积，见 8.6）；② 周期内只解析一次主题（性能而非内存）；③ 默认日志级别与 max-level-info 解耦（防止某个构建配置让每周期分配翻倍）**。详见第 8 节。

### 严重问题速览

| 编号 | 类别 | 位置 | 一句话 |
|---|---|---|---|
| S-1 | 功能正确性 | daemon.rs:744 | 随机模式放弃当日主题时用的是已改写成 Fixed 的配置，pool 被静默忽略，单成员 pool 会整日无壁纸 |
| S-2 | 数据丢失 | commands/engine.rs:105 | "停止引擎"先清空主题映射再停进程，停止失败时用户主题选择已丢 |
| S-3 | 可观测性 | config.rs:688 | 配置解析失败绕过 5 分钟限流，启动即坏配置时每 5 秒一条多行 ERROR |
| S-4 | 功能正确性 | theme_engine.rs:284 | 色板读失败被 ? 升级为整周期失败：壁纸退避到 300s，随机模式丢弃已成功应用的主题 |
| S-5 | 资源上界 | theme/load.rs:45,251 | 主题文件大小与帧数无上限，可让常驻内存涨到几十/几百 MB |
| S-6 | 日志预算 | theme_engine.rs:276 | 失败去重只覆盖"每显示器应用失败"，锁屏/重试/电池路径仍每周期 2–8 条 |
| S-7 | 功能正确性 | platform/windows/wallpaper.rs:352 | 壁纸幂等判断只比路径，主题原地更新后"应用成功但壁纸不变"（medium） |
| S-8 | 真相源破口 | lib/timezone.ts:27 | 前端复刻"更新从哪个源下载"且复刻错（空镜像模板被当成已配置 GitHub 路线） |
| S-9 | 测试保真度 | vitest.config.ts:9 | store 测试实际跑在 Solid 服务端构建上，写 store 不触发响应式更新 |
| S-10 | 维护性 | src/lib/positioner/ | 1574 行 @neut/ui 内部实现副本，零引用零测试 |
| S-11 | 数据丢失 | theme/downloader.rs:127 | 下载前无标记删除 <id>.staging / <id>.old，与清理路径规则自相矛盾 |
| S-12 | 资源泄漏 | theme/downloader.rs:66 | 下载 future 被丢弃（关窗/取消 invoke）后遗留无标记 staging（最大 2 GiB）永不回收，且与下次下载共用固定路径 |

---

## 1. 方法与验证

### 1.1 组织方式

- **8 个独立子审查并行**，各自只读一个不相交范围：太阳/时间/显示器、主题引擎/壁纸、配色/日志/注册表/自启动、daemon 主循环/配置/调度、设置端核心与命令层、网络/更新/下载/归档/缩略图、前端、daemon 内存专项。
- 主线另行完成：架构与模块职责、跨 crate 契约、日志专题、daemon 内存实测、工具链验证、CLI 出口实测、PE 结构/导入表分析、关键结论二次核实。
- 子审查只读、不构建；构建/测试由主线执行，避免 target 争用。

### 1.2 工具链验证（全部通过，说明下列问题不是"编译/测试能抓到"的类型）

| 命令 | 结果 |
|---|---|
| cargo fmt --all -- --check | 通过 |
| cargo clippy --workspace --all-targets -- -D warnings | 通过（debug） |
| cargo clippy --workspace --release --all-targets -- -D warnings | 通过（release） |
| cargo clippy -r -p dwall --features build-script,log-max-level-info --all-targets -- -D warnings | 通过（发布特性组合，AGENTS.md 要求的那组） |
| cargo test --workspace | 全部通过（含 time crate 95 个测试、insta 快照、mockall/proptest） |
| bun run check（tsgo + biome） | 通过，152 文件 |
| bun run test（vitest） | 29 文件 / 188 测试全部通过（但见 S-9：跑在错误的 Solid 构建上） |
| bun run build:vite | 通过；dist JS 457.86 kB（gzip 135.48 kB）、CSS 235.90 kB |

### 1.3 二进制与内存实测

- 用 cargo build -p dwall --release --features build-script,log-max-level-info（即 bun run build:daemon）重建，保证与 HEAD 一致：**689,664 B（674 KiB）**，--version = 0.3.0-beta.9。
- 说明：审查开始时 target/release/dwall.exe 是旧产物（自报 0.3.0-beta.8）；本文数据均取自重 build 后的 HEAD 产物。
- PE：.text 516,608 B、.rdata 115,200 B、.pdata 15,872 B、.rsrc 38,400 B、.reloc 2,048 B、.data 1,024 B；二进制未打包任何主题/图片资源。
- 内存：临时配置（空主题目录、fixed 且不配置任何显示器、关闭锁屏与自动配色、MANUAL 坐标、interval=1，2 台显示器），运行 105 秒约 100 周期，每 5 秒采样：

| 指标 | 首样本 | 平台期（最后 8 样本） | 句柄 | 线程 |
|---|---|---|---|---|
| Private bytes | 2.07 MB | **1.95 MB（1.95–1.95）** | 194 → 191 | 7 → 3 |
| Working set | 17.94 MB | 17.88 MB | — | — |

- 复现性：同协议在旧产物上跑 101 秒得 2.07→1.96 MB、194→191 句柄、7→3 线程，一致。
- **副作用披露**：测量期间启动临时 daemon 并强制结束（已确认无残留）；release daemon 每次打开日志都会轮转，因此本次把用户 %LOCALAPPDATA%/com.thep0y.dwall/log/dwall.log 轮转进了 backup/（历史日志仍在 backup，未删除）。未执行任何改桌面操作（未应用壁纸、未改色板/锁屏）。

### 1.4 局限

- 未跑真实配置的"应用壁纸"路径（会改用户桌面），3–8 MB 的"应用过后"区间引用 docs/technical-comparison.md:75-89 与本次静息实测的差值推理，非本轮新测。
- --check-config 的退出码未实测（GUI 子系统 + Start-Process 等待在 PowerShell 下挂起，docs/headless.md 已记录同类限制）；--help=0、--version=0、未知参数=2 已实测。
- 未做多日 soak，无增长结论基于 100 周期；未运行 nightly/安装包构建链。

---
## 2. 严重问题（12 项）

### S-1 随机模式"放弃当日主题"时忽略用户配置的 pool（功能失效，条件窄）

- **位置**：crates/dwall/src/daemon.rs:744（配合 :378-383、:624-626、:946）
- **现象**：handle_random_mode 把 config 的 wallpaper_mode 就地改写成 Fixed{All(theme)} 后才交给引擎循环；失败 3 次后 abandon_current_random_theme(config) 收到的已是改写后的 Fixed 配置，random_pool() 因此在 Fixed 分支返回 None（=全部主题），"还有没有别的候选"的判断把用户 pool 静默忽略。
- **证据**：

      // daemon.rs:624-626  改写后才进入引擎循环
      config.set_wallpaper_mode(WallpaperMode::Fixed {
          monitor_specific_wallpapers: MonitorSpecificWallpapers::All(theme_id),
      });
      // daemon.rs:744  这里 config 已经是 Fixed
      let mut remaining = filter_themes_by_pool(&available, random_pool(config));
      // daemon.rs:378-383
      WallpaperMode::Random { pool } => pool.as_deref(),
      WallpaperMode::Fixed { .. } => None,

- **影响**：设 pool=["A"]、磁盘上另有未入 pool 的 B/C。A 连续 3 个周期失败 → remaining 变成 [B,C]（本应为空）→ 放弃 A、删除 random_selection.json、重置 selector；外循环用真实 pool 重抽 → 候选为空 → current_theme=None → **到次日之前不再套用任何壁纸**，每 60 秒一条 candidate pool is empty 警告。这正是 daemon.rs:728-732 注释与测试 a_lone_random_theme_is_kept_when_it_cannot_be_applied（daemon.rs:1519）想避免的"随机模式死到午夜"；现有测试的 pool 是 None——random_pool 对 Fixed 与 Random 都返回 None，改写前后没有区别——所以测不出；新回归测试改用非空 pool 才暴露它。
- **建议**：把 pool 快照进 RandomModeState（或让 abandon_current_random_theme 接收改写前的 Option<Vec<String>>）；补"pool 只有 1 个成员且磁盘上还有 pool 外主题"的失败用例。

### S-2 "停止引擎"先清主题映射、后停进程：停止失败会丢用户配置（数据丢失，条件窄）

- **位置**：crates/dwall-settings/src/commands/engine.rs:105-108（clear_theme_config_at 在 :62-94 真正落盘）
- **现象**：

      tauri::async_runtime::spawn_blocking(|| -> DwallSettingsResult<bool> {
          clear_theme_config()?;              // 先写盘：wallpaper_mode 清空
          Ok(stop_daemon()?.is_some())        // 再停进程；失败时已无法回滚
      })

- **影响**：stop_daemon 的失败路径真实存在（终止后互斥量仍被持有、OpenProcess/TerminateProcess 权限失败，process.rs:181-201/236-240）。用户点一次"停止引擎"失败 → 弹错误 toast，但 config.toml 里的每显示器主题映射已被覆盖为空；这是这些选择的唯一持久位置。主题应用路径（theme/applier.rs:23-40）同样先写配置再停进程，并在注释里说明了原因（避免"停止成功但写入失败"）；区别在失败语义：那条路径把停止失败当作非致命（daemon 会重读配置），而 stop_engine 把清空映射放在停止之前且没有回写，停止一旦失败就不可回滚。
- **建议**：改为先 stop_daemon，成功（含 Ok(None)）后再 clear_theme_config；若 clear 失败，返回错误并记录"引擎已停止、映射仍在"（否则下次开窗会依据残留映射自动重启）。两条失败路径语义不同，都要各自钉住：停止失败必须保住映射，清理失败必须保住"已停止"这个事实且被报告。

### S-3 配置解析失败绕过日志限流：坏配置在启动时每 5 秒刷一条多行 ERROR

- **位置**：crates/dwall/src/config.rs:688-691（内层 error!）配合 daemon.rs:442-468（限流与无条件 warn）
- **现象**：daemon 为"配置读失败"设计了 CONFIG_FAILURE_LOG_INTERVAL=5 分钟限流，但 parse_raw_config 每次读取失败都无条件 error!，而"没有上一份可读配置"的分支每 CONFIG_RETRY_DELAY=5 s 重试：

      // config.rs:688-691
      let raw_config: RawConfig = toml::from_str(content).map_err(|e| {
          error!(error = %e, "Failed to parse configuration");   // 无任何限流
      // daemon.rs:442-468：外层限流只保护它自己那条 error!
      None => { sleep(CONFIG_RETRY_DELAY); continue; }          // 每 5 秒重新读一次

- **影响**：以 --config 指向手改坏的文件（headless 典型场景）启动时，约 720 条/小时含多行 TOML 错误块的 ERROR；发布构建里 debug 被编译掉，无法降级。5 MB × 6 份的日志预算会在几小时内被一轮刷完——daemon.rs:37-44 的注释正是为防这件事。带 last-good 时另有一条无条件的 Keeping the last readable configuration warn!。
- **建议**：把"配置读失败"的整条链路日志收敛到 run 的限流器（ConfigReader 只返回错误；只读的 --check-config 例外，它本就要打印）；warn 只在错误状态变化时打一次。

### S-4 色板读取失败被升级成整个周期失败（跨子系统放大）

- **位置**：crates/dwall/src/theme_engine.rs:282-290（调用点用 ?）、crates/dwall/src/color_scheme.rs:552（AC 路径用 ?；对比电池路径 :713-725 只 warn 并继续）
- **现象**：壁纸已成功应用之后，update_color_scheme_with_power 里 let current_color_scheme = self.color_scheme_provider.get_current_scheme()?; 把一次注册表读失败传播成周期 Err；而同一 applier 的写失败、电池路径的读失败都被吞掉并继续（注释写着 "A scheme that cannot be read is not a reason to skip the wallpaper"）。
- **影响**：Personalize 注册表读失败（非 DWORD 值、ACL 拒绝、策略镜像——见 3.4 节第一条）时，daemon 每周期"壁纸成功但 cycle 失败"→ 进入 5s→300s 指数退避（daemon.rs:929-951）：壁纸换帧最多晚 5 分钟；随机模式连续 3 次失败会丢弃当天**已成功应用**的主题；日志每退避一次一条 error。
- **建议**：AC 路径与电池路径一致：读失败只 warn 并 return Ok(())；色板不是壁纸周期的必要条件。

### S-5 主题文件大小与帧数无上限：最现实的一条能把常驻内存推到几十/几百 MB 的路径

- **位置**：crates/dwall/src/theme/load.rs:45（只有条目数上限 32）、:251-268（fs::read_to_string + serde 无上限）、crates/dwall/src/theme_manifest.rs:120-171（同样无上限）
- **现象**：SOLAR_CACHE_CAPACITY 只限**条目数**；每条的字节数由主题文件里的帧数决定，帧数只受文件大小限制（u8 只约束 image index，不约束条目数）。daemon 不跑 ThemeValidator，直接 load_cached_theme_data 就反序列化：

      let solar_config_content = fs::read_to_string(&solar_config_path)?;   // 整体读入
      let solar_angles: Vec<SolarAngle> = serde_json::from_str(&solar_config_content)?;
      if solar_angles.is_empty() { return Err(...); }                       // 唯一的检查

- **影响**：ThemeData 同时保留 angles（24 B/帧）与 FrameIndex（48 B/帧），即 72 B/帧 + 固定头。24 帧主题约 2 KB、32 条 66 KB；但"每分钟一帧"的合理自制主题（1440 帧）≈105 KB/条、32 条 = 3.3 MB；"每秒一帧"的延时摄影（86,400 帧）≈6.2 MB/条，32 条可达 199 MB，解析峰值再乘约 2。触发不需要恶意：headless 用户手工部署主题、或自定义主题目录里放个大文件即可；在 panic=abort + GUI 子系统的发布构建里，OOM 就是一次无痕迹消失。这直接违背 AGENTS.md「常驻分配必须有界」。
- **建议**：两处读取都加显式上限（建议帧数 256，正好对应 u8 索引域；文件大小 1–4 MiB），超限返回命名错误并 debug 记录；补"超限被拒绝"的测试。

### S-6 失败日志去重只覆盖了一个出口：锁屏/重试/电池路径仍每周期刷 2–8 条

- **位置**：crates/dwall/src/theme_engine.rs:276-280（锁屏失败 warn，无去重）、crates/dwall/src/platform/windows/wallpaper.rs:375-383（每显示器每次 SetWallpaper 失败 error!，另见 :256-263、:269-290）、theme_engine.rs:138-144（电池壁纸缺失每周期 warn）
- **现象**：提交 6182726 为"每显示器壁纸应用失败"加了 report_failures 去重（重复降级为 debug），但真正知道失败细节的后端仍自行 error!，锁屏与电池路径也各写各的：

      // theme_engine.rs:276-280
      if let Err(e) = self.process_lock_screen(&solar_position, theme_id) {
          warn!(error = %e, theme_id = theme_id, "Failed to apply lock screen wallpaper");
      }
      // platform/windows/wallpaper.rs:366-384
      Err(e) => { error!(error = %e, monitor_id = ..., "Failed to set wallpaper for monitor"); ... }
      // wallpaper.rs:269-270：重试路径另起一条没有 KV 字段的 warn
      warn!("Refreshing monitor information and retrying...");

- **影响**：一个持续失败（组策略禁止锁屏个性化、某显示器 device path 失效）在默认 15 s 周期下每周期 2–8 条 warn/error；一次 SetWallpaper 失败会依次产生"后端 error + 重试 warn + 后端 error + 重试后 error + 引擎 warn"约 5–6 条/显示器/周期，约 1200–1400 行/小时——正好落在 daemon.rs:37-44 自己描述的"几小时刷完 5 MB × 6"量级。
- **建议**：错误日志只在一个出口产生（engine 的 report_failures，或抽 FailureReport），后端只返回 DwallError；锁屏/电池纳入同一签名去重（target + operation + error）；顺手把 retry_set_wallpaper 那条无字段 warn 改成 KV 形式并降级。

### S-7 主题原地更新后不会再写壁纸（"应用成功但壁纸没变"，medium）

- **位置**：crates/dwall/src/platform/windows/wallpaper.rs:295-341、:352-359；对照 crates/dwall-settings/src/theme/downloader.rs:528-541
- **现象**：has_wallpaper 只比较路径字符串（大小写不敏感），图片内容与修改时间都不参与；设置端更新主题是在**同一路径**换目录（staging rename 到原 theme_dir，图片文件名不变）。重启 daemon 后首轮 has_wallpaper 命中"相同路径" → 跳过 SetWallpaper。
- **影响**：用户点"应用/更新主题"后看到成功，桌面仍是旧图，直到太阳切到另一帧（可能数小时）或换主题。ThemeData 缓存已能感知 theme.toml 变化（load.rs:104-127），但该信息没传到壁纸层。可达性与 Windows 壁纸缓存行为相关，故 confidence: medium（未在真实桌面实测，避免改动用户壁纸）。
- **建议**：给 set_monitor_wallpaper 增加 force（与锁屏一致），在主题缓存失效后的第一个周期强制重设；或把图片 mtime/长度纳入比较签名（多一次 metadata）。

### S-8 前端复刻"更新下载源"规则，且复刻错了

- **位置**：src/lib/timezone.ts:27-33、src/components/settings/AboutSection.tsx:29-35；对照 crates/dwall-settings/src/update.rs:72-79
- **现象**：About 区更新日志链接自己判断"从 GitHub 还是 GitCode 下载"，判据是 settingsStore.config?.network != null；但"选 Mirror 但模板为空"在 Rust 里等同没有镜像（!template.trim().is_empty()），前端却把空字符串当"已配置"。注释还写着 "The rule is the backend's, so this asks the same question with the same inputs"。
- **影响**：上海时区、选了 Mirror 但没填模板（默认状态）的用户：更新包从 GitCode 下载，而 About 的更新日志链接指向 GitHub——正是镜像要绕开的不可达站点，同一窗口两个入口矛盾。
- **建议**：不要在前端复刻该规则；让 check_for_updates_cmd 返回解析后的 UpdateSource 或 changelog URL。若保留前端判断，按 Rust 写法处理 network（字符串 trim 非空 = 镜像；对象 = SOCKS5），并补"Mirror 已选、模板为空"的测试。

### S-9 store 测试跑在 Solid 的服务端构建上：界面响应性回归无法被发现

- **位置**：vitest.config.ts:9-24（只设顶层 resolve.conditions，而 Vitest 5 / Vite 8 在 node 环境下用 ssr.resolve.conditions，不读顶层）；实证：bun run test 的 stderr 出现 [SERVER_WRITE] 警告，而该文案只存在于 solid-js/dist/server.dev.js。
- **影响**：createStore/createSignal 在服务端构建里是"普通对象 + 直接赋值"，createEffect 是 serverEffect。于是 9 个 store 测试断言的是"写进去能读出来"，不是"写入会通知 UI"；"store 更新但界面不刷新"这类回归在当前测试集下不可能被发现，而测试注释明确声称不是这样。这不是生产代码的反模式（生产 webview 走 browser 条件），但是**真实的测试保真度缺陷**。
- **建议**：给测试环境补 ssr.resolve.conditions（或 alias solid-js 到客户端开发构建），确认 SERVER_WRITE 消失；补一个 createRoot + signal + effect 的响应式冒烟测试，防止配置再次静默退化。

### S-10 前端 1574 行 @neut/ui 内部实现副本，零引用零测试

- **位置**：src/lib/positioner/（17 文件 1297 行，文件名与 node_modules/@neut/ui/dist/packages/positioner/src/ 逐一对应）、src/hooks/useScrollLock.ts（145）、src/hooks/useScrollEdges.ts（67）、src/types/、src/lib/index.ts
- **证据**：全仓 grep：createPositioner 只在 positioner 目录内部出现；useScrollLock/useScrollEdges 只有定义处；'@/lib'、'@/types' 桶导入 0 处。AGENTS.md 明确要求 UI primitives 来自 @neut/ui、不要重新引入副本，且「Abstractions are earned」。
- **影响**：10% 的前端代码不被接线、不被测试、随 @neut/ui 升级而腐烂；bun run check 仍要检查它们，审查者也会误以为项目自带 floating 定位引擎。这些文件还混入中文注释，与仓库其余全英文注释不一致。
- **建议**：整目录删除；将来需要定位能力从 @neut/ui 的对外入口引用。

### S-11 下载前无标记删除 <id>.staging / <id>.old（潜在数据丢失，触发条件窄）

- **位置**：crates/dwall-settings/src/theme/downloader.rs:125-131（下载开始前删 staging）、:528-534（swap 时删 backup）；对照同文件 :392-419 的 is_collectable_artifact（要求标记）
- **现象**：

      if staging_dir.exists() { fs::remove_dir_all(&staging_dir).await?; }   // 不看标记
      if backup_dir.exists() { fs::remove_dir_all(&backup_dir).await?; }     // 不看标记
      // 而清理路径：
      if !path.join(marker).is_file() { return false; }                      // 要求标记

- **影响**：validate_theme_id 允许主题 id 以 .staging/.old 结尾（这两个后缀只用于长度余量），daemon 也按目录名应用主题。若主题根下存在名为 Demo.staging / Demo.old 的已安装或手工放置主题，用户点下载 Demo 时会在**下载成功之前**永久删掉它（下载随后 404 也无法恢复）。触发条件窄（当前静态 catalog 的 id 不带这些后缀），但这是模块自己声明为"合法"的命名空间，且同一文件里 cleanup_partials_older_than 还会按后缀删除用户放在主题目录里的 .zip（7 天后消失）。
- **建议**：下载路径复用 is_collectable_artifact 的判定；但只加标记判断还不够——ScratchGuard 在检查之前就已 armed（downloader.rs:122-128），对既有未标记目录提前返回错误时 Drop 仍会删掉它，因此 guard 必须只对本次下载自己创建的目录生效。等价且更简单的做法是把 staging/backup 改成不可能与主题 id 冲突的形式（如 <id>.dwall-staging-<nonce>）。补"已安装主题名为 X.staging 时下载 X 不得删除它"的测试。

### S-12 下载 future 被丢弃后遗留无标记 staging 且永不回收，并与下次下载共用固定路径

- **位置**：crates/dwall-settings/src/theme/downloader.rs:43-80（ScratchGuard::drop 同步 remove_dir_all）、:161-167（stage_archive 是 spawn_blocking，不可取消）；crates/dwall-settings/src/archive.rs:49-56、:127（解压开始即 create_dir_all(target_dir)）
- **现象**：future 被 drop（取消 invoke / 关窗）时，guard 在 runtime 线程上同步删 staging，但 spawn_blocking 的解压任务仍在运行，它开头就会把目录重建出来继续写 → 留下一个**没有 .dwall-staging 标记**的 <id>.staging。而 is_collectable_artifact 对目录要求标记，cleanup 永远不会回收它（最大 2 GiB）；更糟的是它与下一次下载同一主题共用固定路径，旧任务可能继续往新任务的 staging 里写。
- **建议**：guard 里先置 cancel 标志再删除，并等阻塞任务结束（把 JoinHandle 存进 guard）；或每次下载用带 nonce 的唯一 staging 目录，让残留天然可被"无主目录"规则回收。

## 3. 一般问题（按领域，约 50 项）

### 3.1 daemon 主循环 / 配置 / 随机模式

| 位置 | 问题 | 建议 |
|---|---|---|
| daemon.rs:690,701,631 | 随机模式无主题时每 60 s 回外循环：重建 COM 引擎 + 3–5 条日志（此时 "Starting daemon" 文案误导） | 重试不重建引擎；warn 只在状态变化时打 |
| daemon.rs:439-464 | "保留上一份可读配置"的 warn 无条件、每个失败读取打一次 | 与 error 共用限流器 |
| daemon.rs:580,742,845 | 随机模式的 now_local()? 直接终止进程（退出码 1），与"环境性失败一律退避"策略不一致 | 归入 cycle_failure 退避路径 |
| config.rs:420-466 | validate() 不校验两个主题根：接受相对路径（按 CWD 解析，随启动方式变化）、不规范化；settings 侧却要求绝对路径 | 下沉到 Config::validate |
| daemon.rs:821 | list_available_themes 用 to_str() 静默跳过非 UTF-8 目录名 | 至少 debug 记录 |
| config_watcher.rs:56-66 | exists() 把一切错误当"不存在"；等待循环对 Err 的 warn 每 5 s 一条无节流 | 只用 metadata（NotFound→None），失败接入限流 |
| bin/daemon.rs:125-135 | --config 无条件吞下一个 token（--config --once 会把 --once 当路径）；--config= 空值静默退化成默认配置 | 下一参数以 - 开头或空值时返回 usage 错误(2) |
| daemon.rs:516-523 | --once 的写入面未文档化：会写默认 config、抽签并落盘 random_selection.json、轮转日志 | 文档补齐，或 --once 不持久化抽签 |
| daemon.rs:1548-1552 | 部分测试临时目录带 pid、多数不带（并行 checkout 会互删） | 统一 scratch(name) |

### 3.2 太阳 / 时间 / 显示器

| 位置 | 问题 | 建议 |
|---|---|---|
| crates/time/src/lib.rs:43-71 | UtcDateTime::new 只有年份下界（u16 到 65535），days_to_ymd 把超范围钳到 9999-12-31 → 构造成功但读回另一天 | 拒绝 >9999；补 10000 年测试 |
| crates/time/src/lib.rs:405-417 | from_utc 用 utc.timestamp() as i64：u64 超大值截断成负数后被 checked_add 拉回非负，静默返回错误时刻并绕过 Error::Overflow | i64::try_from + Overflow |
| crates/time/src/lib.rs:639-661 | OffsetDateTime 实现 Eq 但 PartialEq 对不可表示值恒 false（含自身），:1020-1031 还用测试固化 | Eq 比较 inner/offset，或让 utc() 饱和 |
| crates/time/src/lib.rs:324-346 | is_before/is_after 用秒粒度，PartialOrd/PartialEq 用毫秒粒度 → 同一对值两种答案 | 统一比较 inner |
| crates/time/src/offset/windows.rs:6-17 | GetTimeZoneInformation 失败被 _ 分支吞掉 → 静默 UTC+0；Bias*60 未检查、返回值未按文档范围钳位 | 返回 Option/Result；checked_mul + 钳位 |
| platform/windows/monitor.rs:112-122,781-793 | 单显示器 target name 查询失败：先 ERROR 后 WARN 各一条，且每 60 s 全量枚举 → 每天约 2880 行 | 降级为一次 warn + 去重 |
| monitor.rs:37-46 + windows/monitor.rs:757-765,806 | 锁屏主题依赖 position_index（枚举序号），重排显示器后缓存保留旧序最长 5 分钟；排序契约无测试（唯一两屏测试自己 sort 掉了顺序） | 以 device_path 为主序，补顺序断言 |
| crates/time 公共面 | start_of_day/end_of_day/is_between_* /add_minutes 系列/add_days/diff_*/from_timestamp_millis 等 15+ 方法只有自身测试在用；add_seconds_unchecked/sub_seconds_unchecked 在 panic=abort 进程里提供无检查加法 | 按调用方裁剪公共面，删除 unchecked 系列 |
| solar.rs:457-488 | Bennett 公式自变量应为视高度，这里喂真高度；近地平线折射高估约 0.09°（日出晚约 20 s） | 改用 Sæmundsson 真高度形式或修正注释 |
| solar.rs:313-327 | pressure_ratio 文档说"缺失回退海平面"，实现对有限越界值钳位到 0.30；debug_assert 位于 clamp 之后恒真 | 越界返回 1.0 或改文档 |

### 3.3 主题引擎 / 壁纸

| 位置 | 问题 | 建议 |
|---|---|---|
| load.rs:296-322 | 缓存命中仍先 canonicalize + metadata；一个周期同一主题被解析 3 次（显示器、锁屏、schedule probe），All 模式下 N 屏 = N+1 次 | 引擎代内解析一次 Rc<ThemeData> 复用（见 8.4） |
| theme_engine.rs:428-431 | resume 强制重设锁屏的标志在调用前就被清空，失败一次即丢失（正是该机制要修的 resume 黑屏场景） | 成功后才清标志 |
| theme_engine.rs:138-144 | 电池壁纸文件缺失：电池下周期上限 60 s → 最多约 1440 条 warn/天 | 状态变化时只报一次 |
| theme/validate.rs:136-181 + theme_engine.rs:469-477 | 主题校验只查文件存在，不查非零字节/可解码；daemon 连 is_file 都不查 | 至少加零字节检查，文档写明"只校验存在性" |
| theme/load.rs:23-34 | 主题 id 直接 join：绝对路径会替换根、.. 可穿越；daemon 侧无 validate_theme_ids | 拒绝含 .. / 根路径的 id，或文档写明"daemon 信任配置" |
| theme/mod.rs:37-38; platform/windows/wallpaper.rs:29-37 | 死错误变体：ThemeManifestMissing、GetWallpaper、AsyncWait 的 #[from] 从未构造；ImageSolarConfigurationMismatch 在 validate.rs:118（缺图）仍会被构造，但 theme_engine.rs:458 的分支不可达且被塞 found: 0 | 删除死变体，mismatch 改成带 missing/expected 的错误 |

### 3.4 配色 / 注册表 / 自启动

| 位置 | 问题 | 建议 |
|---|---|---|
| platform/windows/color_scheme.rs:49-62 | 读 AppsUseLightTheme 不校验类型/长度：REG_SZ 短值得到随机 DWORD；ERROR_MORE_DATA → 每周期失败（放大 S-4）；非 0/1 的 DWORD 静默当 Dark | 校验 REG_DWORD && size==4；只接受 0/1 |
| platform/windows/color_scheme.rs:76-89,103-108 | "缺失值假设 Dark"+"等值快路径"使注释承诺的修复在需要 Dark 时永不发生 | 缺失建模成 Option，任一缺失强制写入 |
| color_scheme.rs:665-673 | 暂停文件写失败仍返回 true → last_applied 永不更新 → 自动切换被永久静默关停，且每 15 s 一条 warn | 写失败返回 false 并限频 |
| platform/windows/color_scheme.rs:145-149 | verify_theme_change 只是 sleep 100ms 再读回自己刚写的值，只比 apps 值；单线程 daemon 白阻塞 | 删掉，或做成真正可观测的校验 |
| color_scheme.rs:650-657 | 冲突判定只有"当前 != 上次写入"一路信号：Windows 自带的浅深色定时/第三方工具都被判成"用户手改"并写 External 暂停，UI 文案对前者是错的 | 至少计数/提示，或读 Windows 自动切换设置 |
| platform/windows/registry.rs:109-117 | ERROR_FILE_NOT_FOUND（正常缺值）记 error!，调用方再记 warn → "未注册自启动"每次都产生一条 ERROR | query 只对真正失败记 error；提供 query_optional |
| commands/color_scheme.rs:24-38 + color_scheme.rs:617-629 | IPC 接受任意 minutes，daemon 把 >1h 的暂停判为时钟回拨并删除 → 120 分钟请求的语义是"立刻被删+异常日志" | 命令侧钳制 0..=60，或按写入时刻判回拨 |
| color_scheme.rs:592-639 + color_scheme_pause.rs:84-89 | 暂停状态两处 TOCTOU：clear_from 可能删掉刚写入的新暂停；read_from 的 is_file+read 之间被删会退化成每周期 warn | 条件删除；NotFound 返回 Ok(None) |
| platform/windows/autostart.rs:105-113 + hooks.nsi:55,63 | uninstall_autostart / NSIS PREUNINSTALL 无条件删除 Run\Dwall（不检查指向哪个副本）；POSTUNINSTALL 整删 com.thep0y.dwall（含 log\），与"日志要留给排障"的注释矛盾 | 删除前比对路径；卸载保留 log\ |

### 3.5 日志

| 位置 | 问题 | 建议 |
|---|---|---|
| logging/src/lib.rs:274-283 | 一旦设了 targets，enabled() 变成"只允许匹配前缀的 target"且对所有等级生效；两个生产入口都 with_target("dwall") → tauri/reqwest/windows 的 error 全部丢弃 | 未匹配时回落到全局级别 |
| logging/src/lib.rs:626-638 | prune_backups 遇到第一个删除失败就 return Err：最旧一份被占用时，每轮多一份新备份、旧备份永远删不掉，MAX_BACKUP_LOGS 失效 | 删除失败继续，最后汇总 |
| logging/src/lib.rs:285-292,368-387 | 每条记录 now_local()（Windows 上 GetTimeZoneInformation + SystemTime::now）+ format_record 一次 String + 无缓冲 File 一次 WriteFile；written 计数在写失败时也累加 | 按秒缓存 offset；成功后再累加 |
| crates/dwall/build.rs:4-10 | 这里的 cargo:rustc-env=DWALL_LOG 是死代码（只作用于本 package，真正读取方在 logging crate） | 删除，注入唯一化到 logging/build.rs |
| logging 默认级别 | 没开 max-level-info 时 logging/build.rs 把 DWALL_LOG=debug 烘进二进制，而 nightly 构建链（tauri.debug.conf.json → build:daemon-debug）正好落在这一侧 → 公开发布的 nightly 默认 verbose，把 debug! 里的经纬度写进日志（geolocation.rs:144-151 注释明确说坐标是个人数据、不进默认流）；docs/headless.md:207-212 却写成需要 DWALL_LOG=debug | 默认级别改 Info，或坐标日志降到 trace；文档补 nightly 默认 verbose |

### 3.6 设置端 / 进程 / 窗口

| 位置 | 问题 | 建议 |
|---|---|---|
| setup.rs:449-465 | 守护进程路径由 argv[0] 推导且不规范化：相对 argv[0] 会把相对路径写进 Run 键，登录时静默失效 | current_exe() + canonicalize |
| main.rs:50-61 | 单实例回调的 3 条日志在 logger 初始化前必然丢弃；只 set_focus，不恢复最小化窗口 | eprintln 或初始化前的最小 sink；补 show/unminimize |
| daemon.rs:110-131 | "互斥量握手"只证明进程已启动，不证明启动成功（daemon 先占互斥量后读配置）→ 可能"假成功"，窗口先显示运行中再翻回 | 观察互斥量后再做短驻留确认，或改注释 |
| window.rs:58-72,112-127 | Win10 上先强制深色标题栏再切"跟随系统"时不撤销 immersive dark mode | 跟随分支按当前系统主题重写属性 |
| commands/config.rs:11-61; commands/color_scheme.rs; commands/random.rs | 若干 async 命令在 tokio worker 上做阻塞 IO（读/写配置、canonicalize、暂停文件），与同 crate 其它命令的 spawn_blocking 约定不一致 | 收进 spawn_blocking |
| setup.rs:59-68 + commands/config.rs:11-23 | 坏 config.toml 在 GUI 里修不了：读失败→config=null→saveNow 直接返回，错误面板只能重试 | 增加"重置为默认（备份坏文件）"命令 |
| commands/catalog.rs:89-102 | catalog 的 JoinError（含 panic）被吞成空列表，前端拿不到错误信号 | 返回 Result |
| process.rs:76-78,103-121 | 停止进程只按"镜像名+会话"，不校验互斥量（--check-config/--version 这类不占互斥量的进程理论上也会被杀） | 终止前确认 daemon_is_running |
| hooks.nsi:45,64 | 安装/卸载删 $LOCALAPPDATA\dwall 与 com.thep0y.dwall\thumbnails，路径与 lazy.rs 的缓存目录不完全一致，存在遗漏/多删混用 | 统一目录清单 |
| commands/engine.rs:15-20 | 为一次 OpenMutex 付一次 spawn_blocking；is_daemon_running 返回永远 Ok 的 Result | 直接 bool |
| filesystem.rs:141-157 | validate_theme_ids 只校验 Fixed，跳过 Random{pool}（不会被 join 成路径，但写路径与读路径的校验集合不一致） | 同时遍历 pool |
| setup.rs:425-430 | resolve_daemon_path 的文档注释被留在 init_logging 头上 | 移动注释 |

### 3.7 网络 / 更新 / 下载 / 缩略图

| 位置 | 问题 | 建议 |
|---|---|---|
| commands/update.rs:66-74 | 更新检查第一段（GitHub release 列表）没有总超时，只有 connect/read 超时；UI 在 checking 时拒绝重试且无取消 | 给检查加总 deadline，下载用更宽的另一个 deadline |
| network/mirror.rs:134-167 | 镜像模板只做占位符替换、不校验 scheme：http:// 模板照用（主题包无完整性校验），而同一模板在 release 构建里又会让更新检查因非 https 直接失败 | 只允许 https（或显式警告） |
| theme/downloader.rs:112-141 | 主题包零完整性校验（无 hash/签名，只有大小/条目上限），信任完全交给传输层；对比 update 有 minisign | catalog/发布流程补 SHA-256 并在下载后校验 |
| network/client.rs:257-270 | 206 但缺/无法解析 Content-Range 时被当作合法续传，可能把整包拼到旧前缀后面 | 206 必须给出 start==downloaded，否则重下 |
| tauri.conf.json:43-47 + update.rs:348-356 | 未开 requireSignedVersion，也没有"manifest version 与选中 tag 一致"的断言；残余降级窗口靠约定维持 | 打开 requireSignedVersion，显式断言 tag/version |
| update.rs:119-124,358-361 | installer_endpoint 用 release 列表里第一个 -setup.exe 无条件覆盖插件按平台选的 URL，且不看架构 | 按进程架构筛选，或只在 manifest URL 明显不可用时重建 |
| theme/downloader.rs:100-221 | 决定"是否替换已安装主题"的唯一编排函数 download_and_extract 零测试（零件都有测试） | 补 4 个集成测试：成功/下载失败/校验失败/取消都不得损坏已安装主题 |
| update.rs:1-11,32-33 | 模块文档写"稳定渠道走 releases/latest"，实现两条渠道都走 releases 列表（40 行后的文档又写对了） | 改文档，避免后人把稳定渠道改回 releases/latest |
| downloader.rs:66-80; thumbnail/storage.rs:49-54; filesystem.rs:247-251; theme/status.rs:60-74 | 若干阻塞 IO 在 async 上下文（含 Drop 里删 2 GiB 目录、缩略图 touch、read_dir、读配置） | spawn_blocking 或 async 版本 |
| commands/update.rs:131-137 | 日志把 proxy 原文写进 info（socks5h:// 允许 user:pass@host），与紧邻注释"只记 host"矛盾 | 只记 host 或 proxy_configured |
| archive.rs:188-224 | 解压写盘未处理长路径（>260），深目录+长 id 会得到裸 ERROR_PATH_NOT_FOUND | verbatim 前缀或明确错误 |

### 3.8 前端

| 位置 | 问题 | 建议 |
|---|---|---|
| styles/i18n.css:59-89 | "CJK 行高补偿"覆盖的是 Tailwind 默认 token（--text-xs--line-height…），而应用只用自定义 --text-* token 且它们没有配套 line-height → 补偿对任何实际文本都不生效（构建产物已验证） | 给自定义 token 补 --text-*--line-height，或删掉这段 |
| styles/i18n.css:21-34 | 字体方案两套且互相覆盖：index.css 用 Windows 原生栈，i18n.css 首选 Inter/Noto（未打包、非系统字体），注释却说是"来自系统字体栈"；与 @neut/ui 自带的 [data-lang] 规则重复 | 只留一处 |
| store/settings.store.ts:355 + random.store.ts:92 | 配置未加载时 applyWallpaperMode 静默 return，随机池保存却当作成功 → UI 显示已应用/已保存，实际什么都没写 | 返回失败并提示 |
| store/fixed.store.ts:160 | resolveMonitorThemes 失败只 log.error（release 无 devtools），调用方都是 void → 点击无任何反馈，与同 store 其它失败路径行为不一致 | toast 提示 |
| views/ThemesView.tsx:271; stage/RandomStage.tsx:286 | 文案语义漂移：清空筛选的按钮写"Done"；"24h"（太阳路径周期）被当每日池徽标 | 新增专用 i18n 键（6 locale） |
| ipc/theme.ts:33,49,71,74; ipc/system.ts:7 | 5 个 IPC 包装零引用（validateTheme/getAppliedThemeID/clearThumbnailCache/getCustomizedThemes/requestLocationPermission），对应 Rust 命令却已注册 | 接线或连同命令删除；CI 加死导出检查 |
| stage/FixedStage.tsx:40-141 vs stage/RandomStage.tsx:53-187 | 两个 stage 各自实现一份同构的取帧/去重/太阳匹配管道，且已出现分歧（一个有 error 回调、一个没有） | 抽 useThemeFrames / useSunMatch |
| layout/AppShell.tsx:36; FixedStage.tsx:124; RandomStage.tsx:184 | 用 createEffect 把派生值镜像进另一个 signal/store（React 式 derived state），两个真相源且落后一帧 | createMemo + resourceValue |
| components/settings/EngineSection.tsx:168,125,118 + settings.store.ts:163,200 | Rust 常量在前端散落复制：interval 1..3600/默认 15、AUTOMATIC_CACHE_MINUTES=120、海拔默认 875 各写两处 | 集中导出（最好 ts-rs 生成） |
| models/config.ts:20 | 手写 Socks5 类型而非从生成的 Network 联合提取 | Extract<Network, {host:string}> |
| store/catalog.store.ts:42; store/settings.store.ts:79 | load() 无进行中序号/互斥，重试按钮在 loading 时仍可点，旧响应可能覆盖新响应（engine.store 已有正确写法） | 复用 seq 保护 |

### 3.9 内存专项中与"优化空间"直接相关的中间项

| 位置 | 问题 | 结论 |
|---|---|---|
| theme/load.rs:50-60 | ThemeData 同时保留 angles（24 B/帧）与 FrameIndex（48 B/帧），daemon 侧只用 frames + angles.len() | 单主题多 33%；32 条 × 24 帧约 18 KB，典型 2 KB——**纸面收益，不建议改** |
| theme/load.rs:45 | LRU 容量 32 对"每屏 1 主题 + 随机模式每天 1 个"是过度配置，条目无 TTL | 最坏约 66 KB（24 帧主题），典型 <10 KB——**不建议单独改** |
| platform/windows/monitor.rs:557-567 | 注释声称 daemon 跳过 friendly name 就"不会把 setupapi.dll 带进进程"，但 PE 导入表里 setupapi.dll 与 shell32.dll 是静态导入（friendly name 是运行期 bool，两条路径都链接进二进制） | 注释与事实不符；收益是工作集 KB 级，**收益/复杂度一般** |
| theme/load.rs:296-322 | 缓存命中仍 canonicalize+metadata（每周期 3 次 × N 屏） | CPU/IO 型，**为性能而非内存而改**（见 8.4） |

## 4. 细节问题（nit，约 25 项）

- 日志/宏：debug!/trace! 在 max-level-info 下把参数表达式包在 if !LOG_MAX_LEVEL_INFO 里（已验证不求值，也不会出现 AGENTS.md 担心的 unused binding，有副作用计数器测试）；无缓冲写、轮转失败、Mutex 中毒都只丢行不 panic——实现正确，只有第 3.5 节的效率 nit。
- crates/time/src/month.rs:41-61：from_u8_unchecked 不是 unsafe fn 却写 # Safety，_ 分支把越界值静默变成 12 月。
- crates/time/src/lib.rs:110-112：timestamp_millis 用 as u64 回绕而非饱和（同 crate 其它地方都做了饱和）。
- crates/dwall/src/platform/windows/monitor.rs:337-357：DevicePath 指针来自 [u16;1] 字段，严格 provenance 下是越界引用读取（Windows 可变长结构的标准读法，low）。
- crates/dwall/src/platform/windows/async_operation.rs:70-87：Status() 返回 Err 时直接去调 GetResults，而 GetResults 在操作仍 Started 时会阻塞——模块承诺的"有界等待"在该分支不成立（可达性低）。
- crates/dwall/src/platform/windows/wallpaper.rs:270：warn!("Refreshing monitor information and retrying...") 没有 KV 字段，违反日志规范。
- crates/dwall/tests/headless_cli.rs:24,232：硬编码互斥量名（与 single_instance.rs:26 重复），并断言 "image format: Jpeg"（绑定 ImageFormat 的 Debug 输出而非文档值）。
- crates/dwall-settings/src/setup.rs:425-430：文档注释错位（见 3.6）。
- crates/dwall-settings/src/commands/window.rs:29-56：open_dir 的"必须是目录"、open_url 的"只允许 http(s)"两个安全守卫零测试。
- crate 级：crates/dwall 未设 publish = false（name "dwall" 在 crates.io 已被占用，误发布会失败，但仍是卫生问题）；workspace 无 [workspace.lints]；release profile 未开 overflow-checks（现有代码用 saturating/checked 补齐，属纵深防御缺失）。
- 前端 nit：SunPathPanel.tsx:189 的 props.fullWidth ? "w-full" : "w-full"（两个分支相同）；biome.json:37 关闭的 a11y 规则里有 noNoninteractiveTabindex 等两条恰好守着 AGENTS 的键盘可操作要求（当前代码干净，但回归无 lint 兜底）；部分迁移测试仍依赖 Debug/JSON 形状断言。
- 文档/注释与实现不一致（除第 3 节已列的几处）：solar.rs:313 的压力比文档、time Error::InvalidYear 文案、"One daemon per session" 与"更早版本不持锁"的兼容说明（属已知限制，非缺陷）。

---

## 5. 架构与 SRP 专题

### 5.1 做对的部分（本次审查里最扎实的结构性资产）

1. **feature-module 布局被真正执行**：没有任何 domain/infrastructure/services/app 分层目录；模块名就是能力名（config/solar/color_scheme/theme_engine/daemon/network/downloader/thumbnail）。跨 crate 只有一个方向的依赖：dwall-settings → dwall → {logging, time}，反向为零。
2. **daemon 与 GUI 的边界是"文件 + 进程生命周期"，没有 IPC**：daemon 从不依赖 GUI、不做主题管理、不联网；GUI 只通过 config 文件、互斥量、日志文件与它交互。这条产品级约束在代码里有清晰体现（dwall lib.rs 的公开面、daemon 只有 --check-config/--once 等出口）。
3. **抽象是被"挣来"的**：四个 provider trait（Position/Monitor/Wallpaper/ColorScheme）都有第二个 mock 实现（tests/trait_mocks.rs），ThemeEngine 因此可测；反过来，Repository/Service 这类抽象一个都没有，没有为了分层而分层。
4. **错误类型收敛**：DwallError 一层 #[from] 聚合 + location_unavailable() 把"用户设置导致的不可恢复"集中在一处，而不是散在 HRESULT 比较里；ConfigWriter 的原子写（唯一临时名 + write_all + sync_all + rename + 失败清理）在两个二进制间共享，跨进程安全。
5. **内存纪律落到代码**：显示器快照 Rc 共享、主题数据 Rc 复用、thread_local 定长槽缓存、LRU 有容量、友好名缓存按在连显示器 prune、日志无内存缓冲、零后台线程（生产代码 std::thread::spawn 只出现在测试；实测稳定 3 线程全是 COM/WinRT 的）。

### 5.2 结构性问题

1. **同一份 config.toml 被两个二进制以不同严格度解释（多处缺陷的共同根因）**：settings 侧有 validate_theme_roots / validate_theme_ids / 绝对路径校验（filesystem.rs:16-157），daemon 侧 Config::validate 只查 interval/坐标/网络（config.rs:420-466），且 daemon 的 get_theme_directory_path 还会直接 join 未净化的 id。S-1（pool 语义）、3.1 节的相对路径/非 UTF-8、3.3 节的 id 净化都从这条裂缝长出来。**建议**：把"路径键必须绝对、无 .."与"theme id 白名单"下沉到 dwall::config::validate，让两个二进制共享同一套不变量。
2. **日志策略散落在调用点，没有单一出口**：同一类"可重复失败"在 ConfigFailureLog（daemon）、report_failures（engine）、backend error!（platform）、暂停写失败 warn（color_scheme）四处各有策略，其中只有两处真做了去重。S-3/S-6 与 3.2/3.4 节的几处失败日志都是同一个结构问题的实例。**建议**：引入可注入的 FailureReporter（签名 → 首次 warn / 重复 debug / 成功后重置），platform 层只返回错误。
3. **Config 被就地改写成"本周期应用目标"，丢掉用户意图**：apply_wallpaper_mode 把 Random 改写成 Fixed 后继续用同一个 Config 类型传递，导致 random_pool() 读不到用户 pool（S-1 根因）。**建议**：区分 UserConfig 与 ResolvedTargets（或把 pool 存进 RandomModeState）。
4. **SRP 例外清单（按"是否值得拆"排序）**：
   - setup.rs（719 行，5 种职责：日志、updater 插件、daemon 路径解析、config 读取回退、资产作用域算法 + 500 行测试）——最该拆，至少拆出 asset_scope 与 daemon_path。
   - theme/downloader.rs（1243 行，5 种职责：下载重试、staging 生命周期、校验、原子替换、启动期清理）——S-11/S-12 的成因正是"清理策略与下载策略没有同一个实现点"；可对称于 thumbnail/ 拆成 staging/cleanup。
   - commands/catalog.rs（556 行）：installed 判定、缩略图排序、custom theme 过滤属于业务规则，按 AGENTS 更适合 theme/catalog.rs。
   - utils.rs（484 行）：宽字符串工具 + 类型化 thread_local 缓存，两类无关能力，名字也不是能力名（AGENTS 要求模块名 = 能力名）。
   - solar.rs（1686 行）：纯天文计算 + 定位错误类型 + 配置策略/缓存接线（TTL 钳位、thread-local vs SharedCache）三件事。
   - ThemeEngine（2084 行）：配置、4 个 provider、3 个可变标志、日志策略、schedule 委托；"报告策略"与"待办强制动作"可抽成小纯逻辑（顺带修好 S-6 与 3.3 节的锁屏标志问题）。
   - settings/daemon.rs（466 行）：进程生命周期 + 日志尾部解析两件事。
   - dwall/src/lib.rs 公开面过大：pub mod color_scheme/solar/theme/wallpaper/platform::windows 全部暴露，settings 直接依赖实现细节（ThemeValidator、read_solar_angles、ConfigWriter、platform 的 registry/autostart/subsystem/single_instance）。这不是缺陷（AGENTS 明确 provider traits 是公共 API），但"公共面 = 实际需要的最小集合"没有执行，且 crate 未设 publish = false。
5. **前端"Rust 是唯一真相源"的两处破口**：S-8（更新源规则复刻错）与 3.8 节的常量散落硬编码。其余前端业务逻辑（池过滤、匹配展示）属于视图派生，可以接受。
6. **死代码是系统性问题而不是孤例**：前端 1574 行 positioner/scroll 副本 + 5 个 IPC 包装 + 1 个 hook（仅自测引用）+ 1 个类型 + 1 个 i18n 键；后端 time crate 15+ 未用方法、4 个死错误变体（ThemeManifestMissing/GetWallpaper/AsyncWait from/CoordinateError::InvalidCoordinates/RegistryError::Close）。仓库没有任何"未被引用"的自动检查（knip / cargo-udeps / tsgo unused），这类腐化只会累积。

## 6. 日志专题

### 6.1 设计评估（设计正确，执行有裂缝）

做得好的地方（均经核实）：

- **编译期裁剪**：debug!/trace! 展开为 if !LOG_MAX_LEVEL_INFO { log! }，发布组合下参数不被求值（有副作用计数器测试 debug_and_trace_arguments_are_not_evaluated），且不是 #[cfg] 移除，避免了 release 下的 unused binding 问题。
- **级别过滤在格式化之前**：enabled() 先返回，record.args() 不会被 to_string；每个 target 的级别在 Logger 构造时捕获（文档明确提示 with_target 的顺序陷阱）。
- **失败不 panic**：中毒 Mutex、不可用路径、坏目录都只丢一行；写失败不会让 daemon 消失（panic=abort 下这是关键）。
- **磁盘上界**：单文件 5 MB 运行时轮转 + 启动轮转 + 保留 5 份备份 + 同秒启动重命名 +1 秒，目录上界约 6 文件/每个 stem。
- **格式**：tracing 风格 KV、debug 构建终端彩色、重定向输出剥离 ANSI（有测试）、release 文件格式统一。

裂缝（详见 S-3/S-6 与 3.5）：错误日志去重只覆盖一个出口；配置解析错误完全绕过限流；正常状态（注册表缺值、未注册自启动）被记成 ERROR；target 过滤把所有依赖 crate 的 error 静默丢弃；prune_backups 遇错即停会让备份上界失效；默认日志级别被 build.rs 与 feature 的交互决定（nightly 默认 verbose 并写坐标）。

### 6.2 定量

稳态（默认 15 s 周期、无失败）：INFO 级约 0–1 条/周期（empty_cycle 只在引擎代内第一次打），日志几乎不增长。

失败态（任一持续失败）：按 S-6 的组合可达约 1200–5000 行/小时；按 5 MB / 平均 200 B/行 ≈ 2.5 万行，即数小时到一天就能把当前文件轮转完、把 6 份历史全部换掉。

---

## 7. UI 设计专题

### 7.1 通过的部分（已独立核实）

- **IPC 边界干净**：@tauri-apps/* 的 23 处 import 全部在 src/ipc/；bindings 未手改（git status 干净、头部带 ts-rs 注释）；业务代码零直连。
- **单一字号体系**：TSX 中 text-[Npx] 与 font-size: 命中 0 处，137 处使用 text-caption/body/… token；1.25/1.5 缩放下最小 10px 的约束在源码层成立。
- **i18n 完整**：6 个 locale 键与占位符完全对齐（脚本核对：en-US 210 键，其余缺失 0 / 多余 0；插值差异 0），除两处合理的示例占位外无硬编码文案。
- **动效**：prefers-reduced-motion 用一个 :root token 覆盖关掉全部无限循环动画（animate-bdot/spin/pulse-ring/pulse/fade-up），animate-in/out 用 0.01ms 兜底保留 animationend——逐类核对无遗漏。
- **键盘可操作性**：73 个 onClick 全部落在 button/Button/TabsTrigger/<Dynamic component={button}> 上；隐藏控件用 display:none（不在 tab 序）；Dialog/Popover/Tabs/Select 来自 @neut/ui（自带焦点管理）。
- **状态与竞态**：配置写队列保证顺序、失败不阻塞后续、失败回滚不覆盖更新的一次 apply；engine.store 有单调 seq；catalog.store 用 installedRevision 合并"加载中完成下载"的竞态；下载/取消、更新资源句柄（pending.close()）都有测试。
- **无注入面**：全仓无 innerHTML/dangerouslySetInnerHTML，release notes 走 JSX 解析；CSP 无 unsafe-inline、img-src 仅 asset:。

### 7.2 问题

除 S-8/S-9/S-10 三项严重问题外，UI 设计层面的问题集中在"设计与实现不一致"和"失败反馈不一致"：

1. **行高体系名存实亡**：i18n.css 的 CJK 1.8 行高补偿覆盖 Tailwind 默认 token，而应用用自定义 token 且没有配套 line-height → 10–13px 的 CJK 文本沿用字体默认行高，密集排版与设计意图不符（构建产物已验证）。
2. **字体两套**：index.css 的 Windows 原生栈与 i18n.css 的 Inter/Noto 冲突，后者还是 @neut/ui 已经提供过的方案；注释与实现不符。
3. **失败反馈不一致**：settings.store 的 apply 失败会 toast，fixed.store 的 resolve 失败只写 console（release 无 devtools），随机池保存还会出现"UI 说已保存、配置没写"的假成功。
4. **信息层级本身没有大问题**：视图分组（Wallpaper/Themes/Displays/Settings）、空态/加载态/错误态基本齐全，侧栏与保存条结构清晰；可优化的是文案语义漂移（Done 当清空、24h 当每日池徽标）与两处 stage 管道重复导致的行为分歧。
5. **可测性**：188 个测试全是 store/纯函数，没有一个组件测试；environment: "node" 且未装 DOM 环境，组件测试在结构上做不到；再叠加 S-9，当前测试集证明的是"状态算术正确"，不是"界面会随之更新"。

## 8. daemon 内存专题：还有多少优化空间？

### 8.1 实测基线（HEAD release 产物，2 显示器，空主题目录，100 个周期）

| 指标 | 结果 |
|---|---|
| 可执行文件 | 689,664 B（674 KiB）；.text 516,608 / .rdata 115,200 / .rsrc 38,400 |
| Private bytes（静息，平台期） | **1.95 MB**（首样本 2.07 MB → 1.95 MB，之后 8 个样本零变化） |
| Working set | 17.88 MB（含共享系统 DLL） |
| 句柄 | 194 → 191（稳定） |
| 线程 | 7 → 3（Rust 代码无线程；3 个是 COM/WinRT 的 RPC 线程） |
| 100 个周期的增长 | 0 |

同一个轴上的静态账本显示：Rust 自己拥有的常驻堆约 **2–4 KB**——Config 约 400 B + 显示器快照约 700 B + 3 个 LazyLock<PathBuf> 约 300 B + 日志结构约 300 B + thread_local 定长槽约 0.5 KB + 分配器元数据。也就是说 **≥99.5% 的私有提交是 OS/DLL/COM/WinRT 的页，不是我们的数据结构**。

### 8.2 内存账本

| 项目 | 归属 | 规模/上限 | 性质 | 结论 |
|---|---|---|---|---|
| PE 镜像 | 实测 | .text 504 KiB / .rdata 112 KiB 等 | 文件后备（共享） | 已最优（opt-level=z + LTO + strip 生效） |
| COW 私有页（ASLR 重定位） | .reloc 2,048 B | ≤88 KiB 估算上限 | 常驻 | 不可动（关 ASLR 是安全倒退） |
| 静态导入 DLL 集 | PE 导入表 | 20 个 DLL，含 daemon 用不到的 setupapi/shell32 | 常驻（工作集大头） | 见 8.4 第 5 项：KB 级收益，不值得 |
| 线程与栈 | 生产代码无 spawn | 主线程栈 reserve 1 MiB + COM 2 线程 | 常驻 | 已最优（3 线程全是 OS/COM 的） |
| COM/WinRT 已提交页 | 一次性初始化 | 静息 1.95 MB；跑过壁纸/锁屏 WinRT 路径后文档实测 7.5 MB | 常驻（一次性） | 只能靠产品开关（锁屏/自动定位）影响，不是代码优化 |
| Logger | logging/src/lib.rs:25-30,54-61 | 结构约 150 B + path 约 80 B；**无行缓冲**；每条记录 2 次 String | 常驻约 0.3 KB / 峰值按条 | 已最优（磁盘侧有 5 MB×6 上限） |
| 配置目录静态 | lazy.rs:53-82 | 3 个 LazyLock<PathBuf> 约 300 B | 常驻 | 已最优 |
| Config + last_good_config | config.rs:298-359、daemon.rs:425-470 | 内联约 250 B + 2 条路径约 140 B；随机池 n×约 40 B；**双份** | 常驻约 0.4 KB（典型） | 双份可忽略，**不建议改** |
| 显示器快照 | windows/monitor.rs:495-529、monitor.rs:16 | 2 显示器约 0.7 KB；Rc 共享，不按调用复制 | 常驻 | 已最优 |
| 太阳帧 LRU（条目数） | theme/load.rs:45 | 32 条（代码明确上限） | 常驻 | 上限正确，容量过大属纸面问题 |
| 太阳帧 LRU（每条字节） | theme/load.rs:50-94 | 96 B + 72 B/帧 + 约 300 B 路径开销；24 帧约 2.1 KB/条 | 常驻 | 32×24 帧约 66 KB；**无帧数上限 → 3.3 MB（1440 帧）/199 MB（86,400 帧），见 S-5** |
| 帧解析峰值 | load.rs:251-268、theme_manifest.rs:120-171 | 约 150–200 B/帧瞬时（文本+中间 Vec+两套表示） | 峰值 | 随 S-5 一起收敛 |
| thread-local 值缓存 | utils.rs:68-231 | 5 槽 ×约 96 B ≈ 0.5 KB，全 Copy 小值 | 常驻 | 已最优 |
| 随机模式状态 | theme/random.rs:65-69、daemon.rs:344-357 | shuffle_order n×约 40 B + abandoned ≤n×约 40 B | 常驻（仅随机模式） | 已最优（受主题数约束） |
| 友好名缓存 | windows/monitor.rs:678-717 | daemon 中恒为空（friendly_names=false）；设置端按显示器 prune | 常驻 0 | 已最优 |
| 每周期瞬时分配 | theme_engine.rs:377/418、load.rs:302-305、wallpaper.rs:324-350、registry.rs:52-98、schedule.rs:149/167 | 25–35 次分配、约 1.5–2.5 KB，全部当周期释放 | 瞬时（不累计） | 可优化，但收益是 CPU/IO（见 8.4 第 2/3 项） |
| Windows API 缓冲 | monitor.rs:148-192、registry.rs:52/98、wallpaper.rs:349 | 仅枚举/查询时分配；query_target_name 用栈结构体 | 峰值/瞬时 | 已最优 |
| COM GetWallpaper 字符串 | wallpaper.rs:66-76 | 每显示器每周期 1 次 CoTaskMemAlloc + 1 次 to_hstring | 瞬时，有 RAII 释放 | 已最优 |

### 8.3 结论：空间还有多少？

**Rust 侧已接近地板。** 在 1.95 MB 的基线里，我们自己的常驻堆贡献小于 0.5%；即使把 SolarAngleCache、随机状态、thread_local 缓存、Config 副本全部删掉，测量上也看不出差别（噪音量级）。因此下列"优化"都不该做：

- 把 SOLAR_CACHE_CAPACITY 从 32 降到"显示器数+2"：最坏省 ≈60 KB，典型 <10 KB。
- 去掉 ThemeData.angles 双表示：最坏 18 KB，典型 2 KB。
- 把 last_good_config 换成 Rc：约 0.4 KB。
- 去掉 daemon 的 setupapi/shell32 静态导入：工作集 KB 级（且注释与事实不符这点仍需修正）。
- 给日志加 BufWriter：减少 syscall，但与内存无关，且在 abort 场景会丢更多日志。

如果只看"常驻字节数"，daemon 的内存工作已经完成。真正影响常驻的是 **功能开关**（锁屏走 WinRT → +数 MB；自动定位走 WinRT geolocator → +0.2 MB 量级）与 **输入上界**（主题文件）。

### 8.4 唯一值得做的三件事（按 收益/复杂度 排序）

1. **给主题文件加大小/帧数上限（S-5）**。这是审查里最现实的一条能把常驻内存从 2 MB 推到几十/几百 MB 的路径，也是唯一值得做的"内存优化"项（配置文件同样被整体读入、字符串常驻，但它是重载替换而不是累积，见 8.6）。约 10 行 + 2 个测试，风险仅是拒绝超大但合法的主题（建议 256 帧，与 u8 索引域一致）。
2. **周期内只解析一次主题（3.3 节）**。同一主题目录一个周期被解析 3 次（显示器循环、锁屏、schedule probe），每次 canonicalize + metadata + 2 个 PathBuf。改成引擎代内解析一次 Rc<ThemeData> 复用：每周期少 8–12 次分配、5–8 次文件元数据调用、1 次 canonicalize；常驻只多几百字节。**收益是 CPU/IO，不是内存**，但它正是 AGENTS.md「避免 per-cycle heap clones」要消除的类型。
3. **把默认日志级别与 max-level-info 解耦（3.5 节）**。没开 max-level-info 的 release 构建默认就是 debug 级：debug! 全在，且**默认执行**——每周期约 8–12 条记录 × 每条 2 次分配 + 1 次无缓冲写，15 s 周期约 5 万行/天，5 MB 日志约 16 小时轮转一次。同时这决定 nightly 是否把经纬度写进日志。

此外两件"顺手但别抱期望"的事：把注册表读从每周期 2–3 次降到 1 次（3.4 节，省的是 syscall）；把 setupapi/shell32 的注释改对（收益 KB 级，或加 delayload/feature 拆分）。

### 8.5 与对外口径的对照

docs/technical-comparison.md:75-89 的口径是：私有工作集约 2 MB（Task Manager 的"内存"列）、私有字节静息约 3 MB / 走过 WinRT 壁纸与锁屏路径后约 7.5 MB（约 430 句柄）、工作集 23 MB 且不算指标。本轮实测静息 **1.95 MB 私有字节 / 17.88 MB 工作集 / 191 句柄**，与同一口径同向且更低（本次配置关掉了锁屏与自动配色，也没有应用壁纸，属于"最静息"的一端）。文档的 3–8 MB 区间因此仍然成立，无需修正；需要补的是 nightly 默认 verbose 与 --once 写入面这两处（见 3.5、3.7、3.1）。

### 8.6 无界增长风险

输入尺寸型的常驻来源有两个：**主题文件（S-5）**与**配置文件**（config.rs:731 用 fs::read_to_string 整体读入；Config 与 last_good_config 双份保留，镜像模板与随机 pool 字符串没有长度上限）。区别在累积性：主题数据按目录缓存、随 LRU 淘汰，属于无界增长；配置每次成功重载会替换上一份，不随周期累积，正常只有几 KB，属于"异常输入可放大一次性常驻"。其余缓存都有明确上界（LRU 32、友好名按在连显示器 prune、abandoned 每天清、last_failures 只留一个 Option<String>、日志无内存缓冲、日志磁盘 6 文件）。实测 100 个周期零增长，与上述静态结论一致。

## 9. 已核实正确的部分（防止"只挑刺"的另一面）

### 9.1 守护进程

- **无 panic 出口**：daemon.rs / bin/daemon.rs / solar.rs / monitor.rs / geolocation.rs / crates/time 的生产代码里没有 unwrap/expect/panic!/越界索引；主函数返回 ExitCode，互斥量守卫在 main 作用域析构，引擎随循环返回被 drop。
- **单实例语义正确**：Local\ 会话作用域；Drop 关闭句柄；ERROR_ALREADY_EXISTS → Ok(None)、ACCESS_DENIED → 视为已有实例、其它错误 → fail-safe（daemon_is_running 视为在跑，acquire 返回 FATAL 而不是猜）。
- **配置/状态写入是"唯一临时名 + sync_all + rename"**，任何一步失败都清理临时文件；两个进程并发写不会共享临时文件；GUI 原子替换 → daemon 只看到完整的新/旧文件。
- **睡眠/唤醒时钟稳健**：截止时间用 Instant；SystemTime 只用来判断"实际睡过头"（时钟回拨只会得到 0，不会误判 resume）；resume 检测在 sleep 返回后立刻做。
- **DST/跨日有兜底**：午夜等待按名义 86400 s 算，但用"本地日期变化"在 ≤5 s 切片后立即结束等待，随机抽签不会睡过新的一天。
- **退避不会溢出**：失败计数先截指数到 16 再移位、saturating_mul，u32::MAX 与 10000 次连续失败都有测试。
- **未知键告警有界**：最多 16 个键、每个 64 字符；legacy 别名不误报；写出的配置再读回无未知键。
- **lazy.rs 不 panic**：目录创建失败只记录 error + 回退；LazyLock 初始化器无可 panic 路径。
- **--once 互斥语义正确**：先拿互斥量、拿不到直接退出 5，早于 logger 初始化与配置读取（被拒时既不轮转日志也不碰桌面）。
- **CLI 出口**：--help=0、--version=0、未知参数=2 实测确认；--check-config 用 console-only logger，绝不打开 daemon 日志文件。

### 9.2 太阳 / 时间 / 显示器

- **太阳数学**：儒略日整数算法 + jdn-0.5+h/24+… 正确（2000-01-01T12:00Z = 2451545.0）；赤纬/黄赤交角多项式与 Meeus 22.2 一致；经度/时区符号正确（北京正午约 04:16 UTC）；EoT 含 0.0018 光行差项并按 ±180° 归一；方位角归一后北半球正午 180°、南半球 0°；天顶 asin NaN 被 clamp 消除；±90° 纬度与 ±180° 经度保持有限；Position::new 拒绝 NaN/∞/越界。
- **位置缓存**：三种语义（永久 / 每次 / TTL）与 utils.get_within 的"过期不淘汰、按窗口裁定"一致；SharedCache 把查-读-存放在同一把锁内，并发 miss 折叠成一次读取；失败不落缓存；TTL 先 saturating_mul 再钳一年，Entry::new 另有 checked_add。
- **WinRT 等待**：只用 async_operation::wait（轮询 Status + GetResults 有预算），没有 get()/join()/IntoFuture；TimeSpan 饱和转换；E_ACCESSDENIED 只在定位边界解释为"被拒绝"。
- **显示器枚举**：DeviceInfoSet 有 Drop；尺寸查询用 NULL buffer 精确取大小并重试 ERROR_INSUFFICIENT_BUFFER；detail buffer 用 Vec<u64> 对齐；友好名不成功不缓存、成功按在连显示器裁剪；daemon 走 without_friendly_names 跳过 SetupAPI 调用；变化检测用廉价 shape 查询 + 60 s 全量兜底；缓存以 Rc 共享。
- **crates/time 日历算术**：Hinnant 算法 + days_since_epoch 双向往返（含 2024-02-29、2100-02-28/03-01）由 proptest 覆盖 1970–9999；MAX_DAYS/MAX_TIMESTAMP_SECS 自洽；end_of_day 在 u64::MAX 饱和。
- **测试形式**：太阳不再用 insta 固化错误，改为 4 个站点的公开正午数据（120 s / 0.25° 容差）+ 物理不变量（至日三角、EoT 极值月份、极点镜像、范围 proptest）——错误符号会被常数项捕获。

### 9.3 主题 / 壁纸 / COM

- **主题缓存**：容量 32 的真 LRU（命中 touch、超限 pop_front），以（源文件、mtime、长度）三元组失效；同秒同 mtime 但长度变化的改写也会重读；后加 manifest 会重读；容量/逐出/命中移动都有测试。
- **manifest 优先于 legacy**，缓存按实际源文件失效；目录约定与 docs/custom-themes.md 一致（custom → images/，curated → <image_format>/，1-based 命名用 u16 + 1 避免 u8::MAX 回绕）。
- **单显示器失败隔离**：逐个应用并收集失败，只有"配置了显示器且全部失败"才让 cycle 失败；无显示器配置时 --once 仍返回 0。
- **锁屏主题选择确定**：monitor_targets 按 (position_index, device path) 排序，取第一个成功应用的主题，不是 HashMap 顺序。
- **COM 安全**：IDesktopWallpaper 生命周期跟随 WallpaperSetter；GetWallpaper 的 CoTaskMem 字符串由 OwnedCoTaskMemString 精确释放（GetWallpaper 失败返回空字符串而非空指针）；CoInitialize 一次性且刻意为不配对 CoUninitialize（注释解释了崩溃原因）；路径比较按 Windows 语义大小写不敏感（有测试）。
- **NaN 帧不会 abort**：匹配用 total_cmp 而非 partial_cmp().unwrap()。
- **cycle 与 schedule 用同一个匹配实现**：FrameIndex 预计算三角函数、单位向量点积比较真实夹角，schedule::images_at 复用，并有逐秒扫描对照测试。

### 9.4 配色 / 注册表 / 自启动

- **注册表句柄生命周期**：RegistryKey 持 HKEY 并在 Drop 中 RegCloseKey；open 失败不产生待关闭句柄。
- **RegQueryValueEx 缓冲**：4 字节 DWORD + 同步 data_size，API 不会越界写；autostart 的"先探长度再读"用字节长度 + 超量分配 + 零初始化，REG_SZ 缺 NUL 也只读到 0。
- **WOW64**：Personalize 与 Run 都不在重定向列表内，不传 KEY_WOW64_* 是正确的。
- **主题通知**：SendMessageTimeoutW 广播 ImmersiveColorSet，静态 NUL 结尾字面量，超时有界，挂起窗口放弃，返回 0 只 warn。
- **暂停时间语义**：until 是 unix 秒（时区无关），DST 前后单调；saturating 加减无溢出；边界归"恢复切换"；损坏文件 → 删除 + warn + 恢复自动切换（安全方向）。
- **迟滞（Schmitt trigger）数学**：Dark→Light 需 alt > base+0.5，Light→Dark 需 alt < base-0.5，死区保持；白夜分支端点语义与测试一致；阈值/白昼缓存带 position/date 参与命中，不会因搬家/跨天给出陈旧值。
- **自启动命令行**：写入带引号的完整路径（阻止未加引号路径劫持）；比较接受带引号/裸路径/空白/大小写差异，测试刻意不触碰真实 Run 键。
- **subsystem 判定**：PE 偏移正确，CUI→Some(true)、GUI→Some(false)、非 PE→None；与 windows_subsystem 属性一致，--install-autostart 据此警告。

### 9.5 设置端 / 网络 / 更新 / 下载

- **守护进程识别**：状态查询用命名互斥量；停止按"镜像名 + 本会话"，且在打开后的句柄上重新校验镜像名以防 PID 复用；从不按安装路径识别（符合 AGENTS.md）。
- **启动等待**：START_TIMEOUT 5s + 50ms 轮询上界，子进程提前退出立即返回；DaemonLauncher 在 debug/release 两条路径都传 CREATE_NO_WINDOW。
- **zip 安全**：enclosed_name 拒绝越界 ..、Windows 下拒绝分隔符/ADS/保留设备名/结尾点空格；逐段 is_unwritable_name 预检；跳过 symlink；条目数 16384 上限；声明大小 + 实际写出双重 2 GiB 上界（copy_bounded）；失败删除半写文件；按块可取消。
- **HTTP**：TLS 从未关闭（native-tls，无 danger_accept_invalid_*）；User-Agent 统一；socks5h（DNS 走代理）；Semaphore(8) 共享；get_text 4 MB / 主题包 2 GiB / 缩略图 32 MB 上限（声明 + 流式双检）；续传用强 ETag 优先、弱 ETag 拒绝 If-Range、416 总长不一致即重来、200 会截断旧部分、validator 只在文件打开/截断后安装；错误 URL 经 redact_urls 脱敏。
- **原子安装**：staging（固定 + 标记）→ ThemeValidator::validate_uncached 校验 → 旧目录 rename backup → staging rename 目标 → 成功后才删 backup，rename 失败回滚旧主题；同主题并发由 DownloadTaskManager 拒绝；进程级单实例由插件保证。
- **更新版本选择**：完全符合 AGENTS.md（稳定只选稳定；预发布只沿同 base，稳定优先；build metadata 用 cmp_precedence；draft/非 semver/缺 latest.json 跳过；永不选相等或更旧）；区域分流也符合（release 列表永远走 GitHub；只有无 SOCKS5、无有效镜像模板且 Asia/Shanghai 才把 manifest/installer 指向 GitCode）；安装包 URL 用 release 列表资产名重建；签名由 minisign pubkey 校验。
- **缩略图缓存**：100 MB 上限 + 最旧优先淘汰、30 天过期、命中 touch、概率清理单飞、per-key 下载锁且锁表裁剪、.part + magic-byte 校验、theme_id 进路径前已校验。
- **路径校验**：validate_theme_id 覆盖 ..、分隔符、非法字符、保留设备名、结尾点空格、UTF-16 长度；move_directory 用大小写折叠 + canonicalize 双重判断"目标在源内"。
- **并发/锁**：config 读-改-写三处都持同一个 CONFIG_FILE_LOCK，且该 Mutex 从不跨 .await 持有（无死锁、无 Send 问题）；资产协议作用域不是 **/*，运行时只允许三个根，已 forbid 的根不可再 allow（有 8 个测试）。
- **IPC 契约**：所有 #[tauri::command] 都注册进 generate_handler!，前端 invoke 的名字/大小写与 Rust 签名逐一对得上；HandleWrapper 覆盖 Win32 句柄并在 Drop CloseHandle；Update 资源句柄每次 close（有测试）。
- **安全**：capabilities 只声明前端真实使用的权限；CSP 无 unsafe-inline、无远程 script/connect；错误序列化对 URL 脱敏；mirror 警告只写 host。

### 9.6 日志（详见 6.1）

编译期裁剪、级别过滤早于格式化、失败不 panic、磁盘上界、格式统一、debug 重定向剥 ANSI——这些都已核实；问题集中在"策略分散"而不是"实现错误"。

## 10. 修复优先级建议

### P0（建议本周处理：数据丢失 / 功能失效 / 排障基础设施）

| 项 | 改动点 | 测试 |
|---|---|---|
| S-2 | commands/engine.rs: 先 stop 再 clear；clear 失败时返回错误并记录"引擎已停止、映射仍在" | 停止失败时 config.toml 不变；成功时 clear 在 stop 之后；clear 失败被报告（三条都要记录调用顺序） |
| S-1 | 把 pool 快照进 RandomModeState，abandon 用快照过滤 | pool=["A"]、磁盘有 B/C、A 失败 3 次：不应放弃也未入池主题 |
| S-3 | config.rs 只返回错误；daemon 的限流器负责整条链路；warn 状态变化才打 | 启动即坏配置 100 次：日志条数有上界 |
| S-4 | color_scheme.rs AC 分支改 warn + return Ok(())，与电池路径对齐 | 注册表读失败时 cycle 仍成功、壁纸不进入退避 |
| S-5 | load.rs/theme_manifest.rs 加帧数与文件大小上限，返回命名错误 | 超限主题被拒绝且不进入缓存 |
| S-6 | 后端只返回错误；FailureReport 统一签名去重；锁屏/电池/重试接入 | 持续失败 N 周期：仅首周期 warn，其余 debug |

### P1（下一个迭代：安全 / 资源 / 一致性）

- S-11/S-12：downloader 复用 is_collectable_artifact 判定；guard 先置 cancel 再清理并等阻塞任务；或每次用带 nonce 的唯一 staging。
- S-8：让后端返回 UpdateSource/changelog URL；否则按 Rust 规则修前端并补测试。
- S-9：vitest 补 ssr.resolve.conditions + 响应式冒烟测试；确认 SERVER_WRITE 消失。
- S-7：set_monitor_wallpaper 增加 force，或把 mtime/长度纳入比较签名。
- crates/time 的两个越界构造入口（3.2 节）与时区失败静默 UTC+0。
- registry 提供 query_optional（3.4 节）；校验 REG_DWORD/长度。
- 锁屏 force 标志失败不清、暂停写失败不返回 true（3.3/3.4 节）。
- CLI 契约、daemon 路径规范化、坏配置可在 GUI 修复、proxy 脱敏、文档注释错位（3.1/3.6 节）。
- 更新检查总 deadline、镜像 scheme 校验 + 主题包完整性、requireSignedVersion（3.7 节）。

### P2（随手清理 / 文档 / 死代码）

- 删除 S-10 的 positioner 副本与 3.8 节的死 IPC 包装；crates/time 裁剪未用公共面与 unchecked 系列；删死错误变体；crates/dwall 加 publish = false。
- 日志：target 未匹配回落全局级别；prune_backups 遇错继续；删除 dwall/build.rs 里的死注入。
- 文档：headless.md 的主题失败描述、nightly 默认 verbose、update.rs 模块头、--once 写入面、run 循环的 Starting daemon 文案（3.1/3.5/3.7 节）。
- 前端：行高与字体、假成功与静默失败、文案语义、stage 管道与 derived state、常量与类型来源、biome a11y 规则、load 竞态（3.8 节）。
- 测试债：download_and_extract 的 4 个集成测试、commands/update.rs 零测试、window.rs 两个安全守卫零测试、report_failures/锁屏恢复失败路径、显示器顺序契约。

### 一条"体系性"建议

上述 12 项严重问题里，7 项（S-1/S-3/S-5/S-6/S-11/S-12 与第 3 节多数一般项）都来自**同一类结构性缺口**：重要不变量（pool 语义、路径校验、失败日志策略、artifact 生命周期、输入上界）没有单一实现点，于是同一规则在 2–4 个调用点各写一遍，其中一两处写错。比逐条修更省事的是：把"daemon 侧配置校验"下沉到 dwall::config::validate、把"失败报告"抽成 FailureReporter、把"artifact 生命周期"收敛到 downloader 的一个子模块。这三处收敛之后，同类缺陷会成批消失。

---

## 11. 附录：方法、数据与限制

### 11.1 本次执行的关键命令

    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --workspace --release --all-targets -- -D warnings
    cargo clippy -r -p dwall --features build-script,log-max-level-info --all-targets -- -D warnings
    cargo test --workspace
    bun run check ; bun run test ; bun run build:vite
    cargo build -p dwall --release --features build-script,log-max-level-info      # HEAD 产物 689,664 B
    target/release/dwall.exe --version / --help / 未知参数                          # 0 / 0 / 2
    # 内存：临时 config + interval=1 + 空主题目录 + fixed 无显示器配置，105 s × 22 采样（5 s）
    # PE 节表与导入表：直接解析 target/release/dwall.exe

### 11.2 子审查分工（交叉验证的来源）

| 子审查 | 范围 | 主要产出 |
|---|---|---|
| solar-time | solar.rs、geolocation、monitor（含 windows）、crates/time | T1/T2/T3/T4/T5/W1/M1/M2/S1-S6 |
| theme-engine | theme_engine、theme/、theme_manifest、wallpaper（含 windows） | TE-1…TE-13 |
| color-logging | color_scheme、pause、registry、autostart、subsystem、logging | C1-C5/R1-R2/P1/P2/L1-L3/B1/T1/S1/A1/Pv1 |
| daemon-core | daemon、bin/daemon、config、config_watcher、schedule、random_state、utils、lazy、tests | D1-D11 |
| settings-core | main/setup/daemon/process/window/commands/monitor_wallpapers | S1-S13 |
| settings-net | network/、update、archive、theme/、thumbnail/、filesystem | N1-N12 |
| frontend | src/ 全部 + vite/vitest/biome/tsconfig | F1-F16 |
| daemon-memory | crates/dwall + logging + time 的分配与常驻 | MEM-1…MEM-8 + 内存账本 |

交叉验证举例：S-5 由 daemon-memory（MEM-1）与 theme-engine（TE-8）独立发现；S-6 由 theme-engine（TE-1）发现并经主线读 platform/windows/wallpaper.rs 复核；S-1 由 daemon-core（D1）提出并有现存测试证明其未被覆盖；S-9 由 frontend（F2）结合主线观察到的 vitest SERVER_WRITE 警告定位；内存数据由主线实测、daemon-memory 的静态账本对账。

### 11.3 数据与副作用

- 内存采样原始数据未落盘（脚本输出见正文表格即可复现）。
- 本次审查在 %TEMP% 下创建了三个临时目录（dwall_review_mem、dwall_review_mem2、dwall_review_cli），不影响仓库；仓库工作树保持干净（git status 无改动），唯一新增文件是本报告。
- 上一轮的收尾台账 code-review-2026-12-17.md（2026-12-22 仍在更新，逐项处置表覆盖 #951–#988，最后一次更新由 #989 完成）随本轮报告合并而移除：本轮报告已重新核实其结论，逐 PR 记录保留在 git 历史中。
- 副作用：两次启动临时 daemon 并强制结束（已确认无残留进程）；release daemon 打开日志时会轮转，因此用户 %LOCALAPPDATA%/com.thep0y.dwall/log/dwall.log 的既有内容被移入 backup/（未删除）。未运行任何会更改桌面/主题的操作。

### 11.4 结论一句话

**这是一个结构清晰、注释与测试都远超平均水准的仓库；它的风险不在"写错代码"，而在"同一条规则写了三四遍，其中一两遍写漏了"——先把 S-1/S-2/S-3/S-4/S-6 这五处收敛掉，收益远大于任何一次内存优化。内存方面，daemon 已经接近地板，唯一真正需要处理的是给主题输入加上界。**
