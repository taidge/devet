# Glitty 与 Devet 的终端复用方案

## 当前实现

Glitty 的 `crates/core` 是共享实现，包名为 `glitty-core`。Devet 根清单通过 Git 的 `rev` 固定 Glitty 提交。两个仓库独立管理锁文件，默认构建无需相邻目录。

| 入口 | 用途 |
| --- | --- |
| `TerminalModel` | 不启动子进程，解析分段输出、回放、响应协议请求、捕获缓冲区。 |
| `Session::builder` | 配置启动、几何、环境和权限。默认走 Alacritty，显式选择 Portable 可安装 Shell 集成或删除环境变量。 |
| `Session::controller`、`rebind` | 视口弱引用，重新绑定使旧输入和旧粘贴许可失效。 |
| `Session::drain_changes`、`snapshot_frame` | 合并唤醒，区分启动、退出和命令标记，读取共享帧。旧版 `frame` 继续返回 Run。 |
| `TerminalView` | 无边框 Glory 窗格。Glitty 桌面共享 Run 视口，保留原生快速绘制。Devet 共享网格与行组件，继续叠加工作台选区、装饰和滚动条。 |
| `devet-terminal::Terminal` | 包装同一底层 `glitty_core::Terminal`，通过 `spawn_monitored` 注入进程采样。保留编辑器的路径、配置、历史、补全排名、命令和快速修复策略。 |

Glitty 桌面从同一个网格直接生成带实时搜索和选区的 Run。嵌入式控件还可接收不可变 Frame 做投影。两条路径共享解析器与网格，各自保留宿主绘制层。Devet 不引入 WebView 或桌面后端。通用示例可在 Glitty 仓库运行 `cargo run --locked -p glitty-core --example embeddable`。

## 验证与复用

两个仓库各自保留根工作区清单和锁文件。以下命令在 Glitty 根目录执行。嵌入示例会创建会话，通过控制器发送输入，检查回显并关闭子进程。无需启动完整桌面应用即可验证嵌入方式。

```powershell
cargo test --locked -p glitty-core --no-default-features --lib -- --include-ignored
cargo test --locked -p glitty-core --all-features --all-targets -- --include-ignored
cargo run --locked -p glitty-core --example embeddable
cargo test --locked -p glitty
cargo run --locked -p glitty
```

Windows 桌面测试中的 Wry 和 Native 各自创建 Tao 事件循环。测试进程内用互斥保护它们从创建到销毁的完整生命周期。可选的 desktop::compare_renderers 需要单独指定 GLITTY_COMPARE 为 cpu、wry 或 gpu，建议使用 Glitty 仓库中的 tools/compare.py。普通测试无需提供此变量。

若要核对两种桌面后端，分别从默认环境和设置 `GLITTY_RENDERER=native` 的进程启动 Glitty。默认配置使用 Wry。Devet 通过 Cargo 功能选择 Portable PTY 和 Glory 视图，未引入 Glitty 的桌面后端。具体分工和跨端验收记录见 [Glitty 与 Devet 终端改造实施计划](PLAN.md#glitty-与-devet-终端改造实施计划)。

## 改造前的设计记录

以下保留最初的比较、迁移顺序及验收依据。原始基线为 Glitty 的 `bb1cb24` 和当时的 Devet 工作区。G 表示 Glitty，D 表示 Devet。

## 推荐决策

由 Glitty 维护唯一的共享终端实现。保留 `glitty-core` 作为普通应用的入口，先在这个 crate 内分出模型、运行时和可选 Glory 视口，不增加第二个公共库。Devet 通过自身的 `devet-terminal` 适配这个库，逐批删除重复逻辑。最终每个会话只运行一个 PTY、一个 Alacritty 网格和一套终端状态机。

两个项目都声明 Rust 1.100 为最低版本，并使用 Glory 0.15.0 和 `alacritty_terminal` 0.26.0。Glitty 已有公开的会话和视口 API，可以先让新功能通过这个入口提供。两套应用均保留窗口、快捷键分发、权限策略、存储和渲染后端的控制权。

```text
Glitty 仓库
  crates/core
    model          Alacritty 状态、协议、坐标、帧、缓冲区、搜索和选择
    runtime        会话控制、PTY 驱动、输出发布和关闭
    view           可选 Glory 控件和 Run 适配
       ↑
  crates/glitty    桌面产品、Tao、Wry、原生 CPU/GPU、布局和设置

Devet 仓库
  crates/terminal  依赖 glitty-core，保留兼容入口、IDE 策略和进程监视适配
       ↑
  crates/app       Glory 原生渲染、Sapid 工作台、编辑器与终端协作
```

箭头从使用者指向依赖。Devet 只引入 Glitty 的库包。公共库不引用两边的二进制 crate、`devet-processes`、Sapid、Tao、Wingy、Wry、wgpu 或系统剪贴板。建议通过模块和 feature 隔离驱动、可选 Glory 视口，待确实需要单独发布时再评估拆包。

## 1. 两套代码已经做到了什么

|主题|Glitty|Devet|迁移决策|
|---|---|---|---|
|启动|G `crates/core/src/lib.rs` 的 `Session::spawn_with` 同步创建 Alacritty tty。Command 有程序、参数和 cwd|D `crates/terminal/src/lib.rs` 的 `Terminal::spawn_with_options` 启动工作线程，内部再创建 portable-pty，可以增删环境变量和配置 Shell|先让两种运行方式接受相同的已解析启动参数，保留同步和异步启动契约|
|I/O|G `pump.rs` 用 polling 和事件驱动 PTY，处理同步更新超时、短命进程退出后的 ConPTY 尾包|D `lib.rs` 有读写工作线程、容量 256 的输入通道和可等待的关闭。D `foreground.rs` 接入本机进程识别|暂留两个驱动，共用解析模型与运行约定。保留快速退出、背压和可等待关闭|
|输出解释|G `shell.rs` 在字节流中捕获 OSC 7、133 和可选 1337 图片|D `engine.rs` 在准确的光标位置处理 OSC 133/633、目录、颜色请求、清屏、切换屏幕与 resize，配套 BEL、OSC 99 等|以 Devet 的边界处理为基础，整合 Glitty 的 PNG 观察器。保持一个 ANSI Processor，另保留只观察边界的流式解析器|
|通知|G `Session::poll` 消费后台事件，部分终端协议回复也依赖它。帧按需缓存|D `Shared::publish` 合并重绘，标题、目录、活动等独立唤醒，`frame()` 取出时确认通知|回复在驱动线程完成，宿主只需被唤醒并提取变更。隐藏时也要响应终端查询|
|可见网格|G `screen.rs` 的 Run 合并样式，携带 Geometry 和私有 Paint，支持 keyed viewport 和原生快速绘制|D `Frame/Span` 含绝对行号、软换行、修订号、光标占格、样式、调色板和命令标记|共享有语义的可见帧，各自从同一帧投影。保留 Run 和旧 Frame 的兼容层|
|输入和搜索|G `input.rs` 支持 Kitty 按键协商、重复与释放，`live.rs` 有可取消的增量搜索|D `mouse.rs` 校验鼠标模式，`paste.rs` 与 `paste_checked` 处理风险粘贴，`Buffer` 支持冻结选区和后台搜索|保留 Glitty 的键盘和实时搜索，吸收 Devet 的鼠标、快照、粘贴复核和历史搜索能力|
|应用整合|G `crates/glitty/src/desktop.rs` 管理会话，`desktop/apace/rows.rs` 和 `output.rs` 优化原生合成|D `crates/app/src/panel.rs` 管理标签和事件，`tools_ui.rs` 绘制网格，`terminal_transfer.rs` 转送跨窗口事件|共用可嵌入视口与控制器，两边的面板、标签和窗口生命周期独立演进|

### 不能直接互换的地方

1. **尺寸和坐标**。Glitty 使用 `Geometry::new(cols, rows, width, height)`，最大 500×250。Devet 接口先行后列，内核上限为 600×300。G `live.rs` 以 `row * 512 + col` 表示位置。放宽列数前应改用有序的 `BufferPoint { row, col }`，区分缓冲区、可见网格与像素坐标。以屏幕代次和内容修订号拒绝过期命中。把 Glitty 的像素格宽高保留下来。
2. **命令与进程退出**。G `shell.rs::exit_status()` 读取命令标记的状态，G `Session::exited()` 表示会话结束。D `Event::Exit(String)` 还承担错误显示。共享 API 分开表达命令状态、进程终止和启动或 I/O 错误。最后一帧先于终止通知，主动关闭可等待回收。
3. **环境变量与启动确认**。D 的 `Profile.env` 可以删除变量。当前 Alacritty tty 的 `Options.env` 为字符串映射，不能直接表达删除。不能将删除降级为空串，也不能为某一会话修改全局环境。驱动不支持时明确报告能力缺失，Devet 在此之前继续使用 portable-pty。
4. **关联会话和视图**。终端从面板移到独立窗口时，正在运行的 PTY、缓冲区和后台事件必须保留。宿主拥有会话，控件仅持有订阅和输入句柄。切换订阅者时检查会话标识和绑定代次，旧的 UI 回调不能写入新会话。初期每个会话只允许一个可调整大小的活动视口。
5. **默认值**。Glitty 目前默认历史为 10000 行，Devet 为 1000 行。保留各自的设置默认值和滚动体验。两端目前均禁用了 OSC 52。PNG、自动回复、通知操作、脚本注入和历史记录写盘均须由宿主按能力开启。

## 2. Devet 模块迁移清单

表中短文件名均指 D `crates/terminal/src/`。这里的“迁入”指连同测试迁移可复用逻辑，先清理对具体宿主类型、设置键与提示文案的依赖。

|顺序|来源|共享库负责|宿主继续负责|
|---|---|---|---|
|第一批| `paste.rs`、`mouse.rs`、`interaction.rs`、`theme.rs`、`colors.rs`、`contrast.rs` |粘贴分类与编码、模式一致性、光标样式、颜色和对比度算法|警告对话框、主题设置和用户快捷键|
|第一批| `frame.rs`、`buffer.rs`、`selection.rs`、`search.rs`、`scrollback.rs` |绝对行号、软换行、宽字符与字节偏移映射、冻结选区、保留行数和搜索命中|查找工具栏、选择高亮颜色和剪贴板写入|
|第二批| `engine.rs`、`cwd.rs`、`directory_rows.rs`、`marks.rs`、`activity.rs`、`history.rs`、`title.rs`、`bell.rs` |终端状态更新、目录时间线、命令边界及耗时、命令输出、标题和铃声事件|标签和任务状态、是否响铃、是否保留外部历史|
|第二批| `lib.rs`、`input.rs`、`foreground.rs` |提取 portable-pty 驱动、写入背压、退出回收和前台进程观察接口|保留 `devet-processes` 查询实现，按需注入观察器。公共库下层不依赖 Devet|
|第三批| `links.rs`、`html.rs`、`scrolling.rs`、`smooth.rs`、`fixed_dims.rs`、`sticky_scroll.rs`、`decorations.rs` |链接识别与位置、HTML 导出、滚动、内容尺寸、命令装饰和吸顶区域的几何数据|打开编辑器或浏览器、剪贴板、工具栏、菜单和渲染策略|
|可选增强| `replay.rs`、`osc99.rs`、`notification_stream.rs`、`auto_replies.rs`、`shell.rs`、`powershell.rs` |显示历史的序列化原语、受限通知解析、可撤销匹配器、可选 Shell 集成脚本|明确同意、复核、持久化位置及清理、回复和脚本执行策略。脚本先清理 Devet 专有标识并验证 Shell 行为|
|暂留 Devet| `profiles.rs`、`launch.rs`、`theme_settings.rs`、`external.rs`、`commands.rs`、`completion.rs`、`quick_fix.rs`、`shell_history.rs`、`guidance.rs` |以后按第二个宿主的实际需求提取提示符位置、路径引用和候选排序等纯逻辑|工作区配置、外部程序选择、项目可信度、运行选中文本、读取个人历史、补全数据源、修复命令执行|

D `crates/app/src` 中可进一步提取 `tools_ui.rs` 的行绘制、选区几何，`terminal_metrics.rs` 的单元格计算和 `native.rs` 的终端专用按键映射。保留 `panel.rs` 的工作台编排、`terminal_profiles.rs` 的项目复核、`terminal_persistence.rs` 的目录与存储策略、`terminal_resources.rs` 的文件与 Git 菜单、`terminal_windows.rs` 的窗口路由。

G `crates/glitty/src` 中保留 `desktop.rs` 的宿主事件循环、`workspace.rs` 的布局文件、`desktop/apace` 的专用合成及设备回退。原有 Wry 客户端继续工作，Devet 的原生路径不引入 Wry、JavaScript 或 Glitty 的桌面依赖。

## 3. 面向调用者的接口草案

普通调用者只需引入 `glitty-core`。建议先保留 `Command`、`Geometry`、`SessionOptions`、`Session::spawn_with`、`Session::frame`、`viewport` 和 `Run`。新建会话用额外的 builder，避免给现有公开结构体直接添加必填字段。已有 `frame()` 返回的 Run 保持原有含义，新接口使用独立的 `snapshot_frame()` 名称。

```rust
// 会话创建示意。wake 由各自的事件循环提供。
let mut session = Session::builder(program)
    .args(args)
    .cwd(folder)
    .geometry(Geometry::new(120, 32, 9.0, 18.0))
    .history(10_000)
    .on_wake(wake)
    .spawn()?;

let controller = session.controller();
let view = TerminalView::new(controller.clone());
// 宿主持有 session。将 view 挂入 Glory 树，或自行绘制下面的帧。
let changes = session.drain_changes();
if changes.frame_dirty && visible {
    let frame = session.snapshot_frame();
    present(frame);
}
```

|接口|具体约定|
|---|---|
|`TerminalModel`|纯模型可在无窗口、无子进程时接收测试字节。统一处理 feed、定时刷新、resize、滚动和重排。输出协议回复和语义事件。禁止在持有网格锁时调用宿主|
|`LaunchSpec`|程序、参数、工作目录、环境变量设置与删除、初始网格尺寸。保留平台路径原始表示，无法表达时返回明确错误。与 UI 图标、配置来源及信任决定分离|
|`Session`|独占会话所有权，支持同步 spawn 和异步 start。异步状态依次报告启动、可用、失败或结束。写入有界并能报告队列已满，关闭可等待。保留 Glitty 的 Drop 关闭兜底|
|`Controller`|可克隆的输入句柄，接收键、鼠标、焦点、粘贴及 resize。复核粘贴时绑定会话和模式，审批返回时重验。原生事件先由宿主消费快捷键，再映射成不含平台窗口类型的输入|
|`Frame`|按需发布不可变可见行，带会话代次、修订号、缓冲区起点、可见起点、列数、软换行、样式、宽度、光标、标记及调色板。色彩保留默认、索引与真彩表示。通过 Arc 复用，避免先生成 HTML 或十六进制字符串再解析|
|`BufferSnapshot`|需要冻结选区、历史检索或导出时才捕获，不能在每一帧复制完整回滚区。历史恢复只进入显示缓冲，绝不回写 PTY、触发通知或执行自动回复|
|`TerminalView`|可选、无标题栏的 Glory 控件，负责尺寸测量、绘制、焦点、IME 锚点、指针位置和滚动。支持宿主插入标记和高亮。Devet 可先只取 Frame，Glitty 可继续将 Run 送入原生优化路径|

同一条流的每个片段只推进一次主网格。刷新通知可以合并，协议回复、命令结束、进程退出和错误保持有序。消费变更的同时若有新输出，下一次唤醒不可丢失。不能因隐藏窗口、冻结选区或切换所属窗口而停止终端协议处理。

## 4. 改造顺序与交付条件

|阶段|Glitty|Devet|通过条件|
|---|---|---|---|
|0 现状基线|记录现有 PTY、图像、实时搜索、Native 绘制结果和性能|记录真实 Shell、重排、冻结、回放、分屏、移窗和粘贴行为|可反复运行同一组输入记录，固定尺寸和默认配置，保存基线结果|
|1 接口与首个复用点|在 `glitty-core` 中拆分 model、runtime、view，给 Glory 加可选 feature 并保持默认可用。先提取坐标、颜色与粘贴纯算法|通过现有 `crates/terminal` 转发纯函数，沿用 `crate::terminal` 入口，建立双项目契约测试|关闭视口仍能编译模型和运行会话。Devet 实际调用共享粘贴逻辑，两边旧 API 用例通过|
|2 共享模型|合并控制序列边界、数据帧、回滚、搜索和命令历史。Glitty 的旧 Run 由共享帧转换|先保留原 PTY，改用共享模型产出旧 Frame。通过后删除本地重复网格和解析器|相同字节流在两套宿主中产生一致的可见文本、光标、标记、回复和目录。只比较有意统一的行为|
|3 共享运行时|一个 Session 对外，两个驱动对内。统一输入、事件和回收接口|移植已有 portable-pty 驱动，注入可选进程监视、环境和 Shell 启动配置|同一套驱动契约测试覆盖快速退出、后台查询、超量输入、终止和 resize。数据证明一个驱动足够后再合并|
|4 共享视口|交付纯 Rust 的单窗格 TerminalView 和无边框嵌入示例，继续支持已有 viewport、Wry 和 Native 投影|先用一个独立测试面板接入，再覆盖底部、编辑器侧边和独立窗口。逐个去掉旧转换层|中文、组合字符、字体、指针、滚轮、IME 和可访问性通过，拖动与重绘成本无明显回退|
|5 增强与清理|按需增加 Shell 集成、通知和命令输出等能力|保留工作区专有功能和复核，删除完成迁移的实现|共享逻辑的测试随实现移动，两边保留真正的宿主集成测试。两个仓库能独立检出和构建|

### 包与依赖

- 当前 `cargo tree -p glitty-core -e normal` 可以看到 Glory 和 Alacritty，未见 Wry、Tao、wgpu 或 Sapid。G 的 `crates/glitty` 单独启用桌面能力。保持此方向，并在后续把各 crate 的依赖版本集中到各自的根 Cargo.toml。
- 推荐默认保留 `glory-view` 和 `pty-alacritty`。Devet 可从 `default-features = false` 开始，先只用模型，后续选择 `pty-portable` 和视口。两个驱动同时编入时由配置明确选择。feature 名为拟定名称。
- 本地联调时只在 D 根 `[workspace.dependencies]` 放置一条 `glitty-core = { path = "../glitty/crates/core", default-features = false }`，D `crates/terminal/Cargo.toml` 使用 `glitty-core.workspace = true`。两个 Cargo workspace 保持独立，CI 和正式交付使用已发布版本或固定的 Git 提交，避免要求其他机器也有相同的目录结构。
- 当前 D `crates/app/src/main.rs` 已通过 `use devet_terminal as terminal` 提供适配入口。跨 crate 不能直接给外部类型写固有 impl。纯类型可以重新导出，带编辑器专有方法的 Terminal 保留本地包装，内部持有共享 Session。现有 `devet-terminal` 对 `devet-processes` 的依赖到此为止。

### 验收重点

1. **模型对照**。使用同一录制数据分别喂入两套测试实例。覆盖 UTF-8 分片、OSC 及 CSI 截断、同步输出超时、软换行、中文宽字符、组合符、备用屏切换、命令边界、响铃及同一读包中的颜色查询和改色。生产环境不同时运行两套解析器。
2. **坐标冲突**。分别在 500、512、513、600 列测试搜索和选择。特别检查零基的 `(0,512)` 与 `(1,0)` 不会混淆。测试 10 万行历史淘汰、缩窄再扩宽、后台搜索期间清屏和旧视图命中。
3. **运行时对照**。验证环境变量设置、删除与空值的差异，带空格与非 ASCII 的 cwd，带参数的 Shell，ConPTY 启动即 resize、短命令退出不丢尾包、Unix 前台进程变化、用户关闭和子进程自行退出。启动失败不得先报告已运行。
4. **安全边界**。回放不能发协议回复、自动输入、弹通知或重跑命令。拒绝授权后不写入。粘贴复核期间切换 bracketed paste 模式应重新核验。OSC 目录仅作为提示，文件跳转与新会话 cwd 由宿主验证。
5. **宿主与性能**。Glitty 保留 `tests/pty.rs`、`tests/unix.rs`、`live.rs` 压测和 Native CPU/GPU 像素基准。Devet 保留终端转移时 PID、变量、工作目录及在途事件校验。比较启动到首帧、持续输出、后台标签 CPU、每帧分配、滚动延迟和多会话内存。用同机同配置的基线判断，避免凭源码推断性能。
