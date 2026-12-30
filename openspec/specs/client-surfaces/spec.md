# client-surfaces Specification

## Purpose
定义应用入口、机器可读输出与会话存储之间的职责。覆盖 CLI 路由、headless 的输出格式，以及展示更新和持久化事实的分离；具体终端布局和全部命令参数尚未在此穷举。

## Requirements

### Requirement: Shared application entry
grow CLI SHALL 根据命令和参数路由到交互界面、Agent 服务或 headless 执行入口。

#### Scenario: 无交互运行
- **WHEN** 用户提供 headless prompt 参数
- **THEN** 构造 HeadlessOptions 并进入 headless 路径；CLI 管理命令由各自分支处理。

证据：`crates/codegen/cli/src/main.rs` — `HeadlessOptions`。

### Requirement: Machine readable headless output
headless SHALL 按 OutputFormat 区分 JSON、StreamingJson 与 StreamingMessagesJson 输出。

#### Scenario: 流式机器读取
- **WHEN** 输出格式选择 streaming messages JSON
- **THEN** 通过对应事件封装输出；include_partial_messages 控制该格式的部分消息事件。

证据：`crates/codegen/pager/src/headless.rs` — `HeadlessEmitter`。

### Requirement: Session storage separation

会话存储 SHALL 区分 summary、权威 Timeline、Sideband 与既有 artifacts/rewind 资源。持久展示历史 SHALL 从 Timeline 事实及其来源引用重建，不再读写独立 updates.jsonl。实时 ACP/Grow session/update 协议保持。

#### Scenario: 恢复本地会话
- **WHEN** 读取新格式会话
- **THEN** 校验 Timeline 与必要引用，从同一事实派生模型上下文和完整历史；summary 不替代权威事实，目录不需要 updates.jsonl。

### Requirement: Update version probe process lifetime
自更新的目标版本探测和候选二进制冒烟检查 SHALL 将直接校验子进程的生命周期绑定到本次等待；超时或取消等待后 SHALL 请求终止该直接子进程，避免校验失败后继续后台运行。

#### Scenario: 校验超时
- **WHEN** `--version` 进程未在既定超时内退出
- **THEN** 校验返回失败，直接校验子进程被终止。

#### Scenario: 等待被取消
- **WHEN** 调用方取消正在运行的版本校验 future
- **THEN** 已启动的直接校验子进程被终止。

#### Scenario: 正常返回
- **WHEN** 版本进程正常退出并返回有效版本
- **THEN** 版本探测返回解析后的版本，冒烟检查返回成功。

证据入口：`crates/codegen/update/src/auto_update.rs` — `probe_version_by_exec`、`smoke_test_binary`。此要求不包含刻意脱离父进程的后台更新任务，也不承诺终止任意派生后代树。

### Requirement: Bounded post-update completion generation
自更新 SHALL 对每个 shell 的补全生成设置 10 秒子进程等待上限；超时或取消时请求终止直接子进程。补全生成命令失败 SHALL 不阻止后续补全步骤，也不覆盖已有补全文件。

#### Scenario: 补全进程超时
- **WHEN** 单个补全命令在 10 秒内未退出
- **THEN** 终止该直接子进程，保留目标文件并允许继续下一 shell。

#### Scenario: 更新等待取消
- **WHEN** 补全子进程运行期间调用方取消等待
- **THEN** 已启动的直接子进程被终止，已有补全文件保持不变。

#### Scenario: 成功与失败输出
- **WHEN** 补全进程结束
- **THEN** 只在成功且输出非空时更新目标文件；失败或空输出保留原文件。

证据入口：`crates/codegen/update/src/auto_update.rs` — `regenerate_completions`。不承诺任意派生后代树和文件系统调用的时限。

### Requirement: Download cleanup requires known stale age
自更新清理下载目录时 SHALL 只删除已确认文件年龄超过清理时限、且满足既有保留策略的旧版本候选；未来时间戳和无法读取的年龄 SHALL 不构成删除依据。

#### Scenario: 系统时钟回拨
- **WHEN** 可清理候选的修改时间晚于当前时间
- **THEN** 保留该文件，其他明确过期候选仍按保留策略清理。

#### Scenario: 正常旧版本清理
- **WHEN** 候选年龄明确超过清理时限
- **THEN** 删除不属于保留集合的旧版本，当前版本、保留的上一版本及新文件保持不变。

证据入口：`crates/codegen/update/src/auto_update.rs` — `cleanup_old_downloads`。不承诺文件系统竞争下检查与删除的原子性。

### Requirement: Download retention groups platform artifacts by version
下载目录清理 SHALL 保留当前版本及当前版本之外最高版本的全部已识别平台产物。保留结果 SHALL 不依赖文件枚举顺序，其他候选仍受既有年龄保护。

#### Scenario: 多平台上一版本
- **WHEN** 当前版本与最高其他版本各有多个平台产物
- **THEN** 两个版本的全部产物均保留，明确过期的更旧版本产物可删除。

#### Scenario: 回退安装
- **WHEN** 安装版本低于下载目录中的其他版本
- **THEN** 仍保留当前版本及最高其他版本的全部平台产物，不将其他版本选择改成只允许低于当前版本。

证据入口：`crates/codegen/update/src/auto_update.rs` — `cleanup_old_downloads`。不是每个平台单独选择一个不同的保留版本。

### Requirement: LSP inspection preserves permitted fallback visibility
LSP 配置诊断 SHALL 使用报告的项目信任结果展示允许来源合并结果，并在项目未信任时另列被禁用的项目定义。同名允许项 SHALL 不被禁用项目项遮蔽。

#### Scenario: 未信任项目与插件同名
- **WHEN** 项目定义与允许插件来源同名且项目未信任
- **THEN** JSON 和终端条目包含允许来源及明确标记 untrusted 的项目来源，允许项在同名禁用项之前。

#### Scenario: 项目已信任
- **WHEN** 项目已获信任且存在同名覆盖
- **THEN** 诊断显示项目覆盖结果，不额外重复列出已启用的低优先级同名配置；禁用插件定义以禁用标记单列。

证据入口：`crates/codegen/shell/src/inspect/mod.rs` — `list_lsp_servers`、`LspServerEntry`。此视图不宣称列出正在运行的服务器。

### Requirement: LSP inspection distinguishes plugin activation
LSP 诊断 SHALL 从插件注册表取得启用与信任状态；只有已启用且已信任插件参与允许来源合并，其他插件的声明作为独立诊断项展示。禁用和未信任 SHALL 分别以 disabled、untrusted 表达，终端与 JSON 使用同一状态。

#### Scenario: 禁用插件与活动插件同名
- **WHEN** 已信任但禁用插件与已启用插件定义同名服务器
- **THEN** 允许来源仍来自活动插件，禁用声明另列并标记 disabled，不遮蔽允许来源。

#### Scenario: 插件不受信任
- **WHEN** 插件已启用但未受信任
- **THEN** 其声明仅以 untrusted 诊断项展示，不进入允许来源合并。

证据入口：`crates/codegen/shell/src/inspect/mod.rs`、`crates/codegen/tools/src/implementations/lsp/config.rs`。展示不启动 LSP 进程。

### Requirement: Web fetch classifies HTML and PDF by media type
web_fetch SHALL 仅按 Content-Type 分号前的媒体类型判断 HTML/XHTML/PDF，忽略该部分大小写，参数和相似子类型 SHALL 不触发这些格式处理。

#### Scenario: 大写合法类型
- **WHEN** 响应为 TEXT/HTML、APPLICATION/XHTML+XML 或 APPLICATION/PDF
- **THEN** 分别按 HTML/XHTML 转换或 PDF 保存分支处理。

#### Scenario: 参数或相似类型
- **WHEN** 纯文本参数包含 text/html 或 application/pdf，或类型为 application/pdf-extra
- **THEN** 不因子串而进入 HTML/PDF 分支；纯文本内容保留，其他类型走既有分类。

### Requirement: Pager skill discovery delegates advertisement to reload
Pager 收到 Skills discovery 事件 SHALL 先维护目录监听，再请求技能重读；同一消费分支 SHALL 不因新目录注册额外请求独立命令发布，发布由重读完成路径负责。

#### Scenario: 新技能目录
- **WHEN** Pager 收到 Skills 事件并补挂新目录
- **THEN** 请求 ReloadSkills，不额外发送 AdvertiseCommands。

#### Scenario: 仅 workflow 修改
- **WHEN** Pager 收到 Workflows 事件
- **THEN** 维护监听后仍直接请求 AdvertiseCommands。

### Requirement: Failed screen mode persistence remains retryable
屏幕模式未配置时的保存失败 SHALL 恢复未配置状态，不把显示默认值记成已配置值。再次选择目标模式 SHALL 能重新发起保存。

#### Scenario: Failed initial fullscreen selection
- **WHEN** 原始 screen_mode 缺失，选择 Fullscreen 后保存失败
- **THEN** 回滚后仍为未配置，再次选择 Fullscreen 产生新的保存请求。

### Requirement: Sequential setting choices retain persistence ownership
同一普通设置的连续保存 SHALL 有确定顺序，较早失败 SHALL 不覆盖用户较新的待保存选择。所有待保存修改失败后 SHALL 恢复最后确认状态，而非未保存的中间值。

#### Scenario: Earlier failure with newer choice pending
- **WHEN** 同一设置已有更新选择，较早保存失败
- **THEN** 最新选择继续可见并继续保存。

#### Scenario: Consecutive failures
- **WHEN** 同一设置的连续修改均保存失败
- **THEN** UI 恢复到这些修改之前的最后确认状态。

#### Scenario: Latest queued choice and recursive reset
- **WHEN** 一个设置保存进行中，用户反复修改该设置，或通过递归 reset 动作修改
- **THEN** 每个 key 最多一个请求在途并保留最新排队选择，递归动作不重复登记；其他 key 可独立保存。

### Requirement: Default permission writes use ordered settings persistence
默认权限修改 SHALL 使用普通设置的顺序保存和回滚基线协调，且 SHALL 不改变当前会话权限或发送会话权限通知。

#### Scenario: Earlier default permission write fails
- **WHEN** 用户连续选择不同默认权限，较早保存失败
- **THEN** 最新选择继续可见并保存，连续失败回到最后确认默认值。

#### Scenario: Active session permission remains separate
- **WHEN** 默认权限保存成功或失败
- **THEN** 当前会话权限不变，未来会话仍按最终保存的默认配置初始化。

### Requirement: Interactive session export resolves paths against session cwd
交互式 /export 的相对文件路径 SHALL 在展开 ~ 后按活动会话 cwd 解析，与会话路径补全的目录基准一致。

#### Scenario: Session cwd differs from process cwd
- **WHEN** 用户提供相对导出路径且会话目录不同于进程启动目录
- **THEN** 文件写入会话目录下对应位置。

#### Scenario: Absolute export path
- **WHEN** 展开后的导出目标是绝对路径
- **THEN** 保留该绝对目标，不附加会话目录。

### Requirement: Clipboard statistics count Unicode characters
共享剪贴板反馈的字符数 SHALL 按 Unicode scalar value 计算，不得将 UTF-8 字节数标为字符数；字符与行数单位 SHALL 使用正确单复数。

#### Scenario: Multibyte text
- **WHEN** 复制文本包含中文或 emoji
- **THEN** 每个 Unicode 标量计为一个字符，不按编码字节数计数。

#### Scenario: Empty and multiline text
- **WHEN** 文本为空或包含换行、组合字符
- **THEN** 字符计数覆盖全部 Unicode 标量，行数仍按 str::lines，空文本为零字符零行。

### Requirement: Transcript file export commits completed content atomically

TUI 显式 transcript 文件导出 SHALL 先完整写入同目录临时文件并同步，再原子替换普通目标；提交前失败 SHALL 保留旧内容并清理临时文件。CLI 会话树导出的目录提交 SHALL 遵循 `Transcript directory publication never overwrites an existing target`，不得把单文件原子性当作整棵树发布保证。

#### Scenario: Partial temporary write fails
- **WHEN** 临时文件已写入部分内容后发生错误
- **THEN** 导出失败，原目标内容保持不变且临时文件清理。

#### Scenario: Existing symbolic link
- **WHEN** TUI 显式文件目标为指向现存普通文件的符号链接
- **THEN** 提交替换链接目标，保留符号链接；悬空链接报错。

#### Scenario: Permissions and special targets
- **WHEN** TUI 显式文件目标为已有普通文件、新文件或非普通文件
- **THEN** 已有权限保留且只读目标拒绝；Unix 新文件默认私有权限；非普通目标拒绝。

### Requirement: Interactive export waits for history replay completion
交互式完整会话导出 SHALL 输出完整验证历史。存在未加载历史页面时 SHALL 使用完整历史读取入口，读取失败不得发布部分导出。

#### Scenario: History still loading
- **WHEN** 当前视图只有部分可见消息，且完整历史读取失败
- **THEN** 导出报告读取失败，不写文件或剪贴板。

#### Scenario: History loaded
- **WHEN** 完整历史读取成功
- **THEN** 导出包含选定分支全部可导出消息。

#### Scenario: An assistant message is outside the resident page
- **WHEN** `/copy N` requests an assistant message older than the resident history window
- **THEN** Pager resolves the requested ordinal in verified history on a worker and applies the result only to the original session binding. A failed read leaves the destination untouched.

### Requirement: Assistant copy file uses session cwd
交互式 /copy 的显式相对文件路径 SHALL 在展开 ~ 后按活动会话 cwd 解析，绝对路径保持原目标。

#### Scenario: Relative copy destination
- **WHEN** 会话目录不同于进程目录且提供相对复制文件路径
- **THEN** 文件写入会话目录，内容为选定 assistant 消息。

#### Scenario: Existing copy privacy
- **WHEN** 指定相对或绝对目标文件
- **THEN** 继续使用复制文件的私有权限策略，不因目录修复改用导出的权限继承规则。

### Requirement: Copy files commit private content atomically
显式复制文件和默认备份 SHALL 使用同目录临时文件完整写入并同步后原子提交；提交前失败 SHALL 保留旧内容并清理临时文件。Unix 临时文件及成功目标 SHALL 为 0600。

#### Scenario: Partial copy file write fails
- **WHEN** 临时文件部分写入后发生错误
- **THEN** 原目标内容和权限不变，临时文件清理。

#### Scenario: Previously public copy file
- **WHEN** 原目标为 0644 且新复制成功
- **THEN** 新目标包含完整文本且权限收紧为 0600。

#### Scenario: Symbolic link copy target
- **WHEN** 路径是现存普通文件的符号链接
- **THEN** 保留链接并更新其目标；悬空链接、非普通或只读目标报错。

### Requirement: Assistant copy formats only the selected message
/copy N SHALL 从最新 assistant 消息倒序选择，找到目标后停止扫描并只格式化目标消息，不为选择创建所有历史正文副本。

#### Scenario: Selected message among mixed blocks
- **WHEN** scrollback 混有用户和系统块，N 是有效 assistant 序号
- **THEN** 只按 assistant 消息倒序计数并复制对应内容。

#### Scenario: Invalid copy index
- **WHEN** Action 的 N 为零或超过 assistant 消息数量
- **THEN** 返回明确提示，不 panic 且不输出文件或剪贴板。

### Requirement: Copy notices preserve delivery evidence
交互式 /copy 和 /export 的持久通知 SHALL 保留实际后端及确认程度，不得将未确认发送描述为已到达剪贴板。

#### Scenario: Unverified send with backup
- **WHEN** 复制结果为未确认发送且存在备份文件
- **THEN** 通知保留发送语义并显示备份位置，不宣称已复制到剪贴板。

#### Scenario: Confirmed backend and failures
- **WHEN** 后端已确认、仅文件成功或全部失败
- **THEN** 分别保留该后端反馈、文件回退位置或失败提示，成功备份位置仍可见。

### Requirement: Copy rejects invalid numeric indices instead of writing files
/copy 的首个参数若为带单个可选正负号的 ASCII 整数字面量，SHALL 作为序号解释；零、负数或超范围值 SHALL 返回错误，不得回退为文件路径。

#### Scenario: Invalid integer with optional destination
- **WHEN** 输入为负数、零或超范围整数字面量，可能带后续文件参数
- **THEN** 解析返回错误，不创建复制文件 Action。

#### Scenario: Explicit numeric filename
- **WHEN** 文件名通过 ./ 前缀或扩展名明确为路径
- **THEN** 继续按文件目标解析，合法正整数序号也保持原语义。

### Requirement: Explicit transcript file writes run off the UI thread
交互式 /copy 和 /export 的显式文件输出 SHALL 在快照内容与目标后，通过后台任务执行文件 I/O，不在 UI dispatcher 中执行写入或同步。

#### Scenario: Slow file write
- **WHEN** 显式文件输出的底层写入尚未完成
- **THEN** dispatcher 已返回，成功反馈等待实际提交结果。

### Requirement: Transcript file jobs preserve order and origin
同一 Pager 应用的显式会话文件任务 SHALL 串行按提交顺序执行，待处理请求数量 SHALL 有限；结果反馈 SHALL 绑定原 agent/session。

#### Scenario: Repeated destination
- **WHEN** 前一文件任务未完成时再次提交同一路径
- **THEN** 后一任务等待前一任务完成，最终内容按提交顺序确定。

#### Scenario: Origin no longer matches
- **WHEN** 完成时原视图已移除或绑定其他会话
- **THEN** 不给新会话发布旧任务反馈，但仍推进待处理队列。

#### Scenario: Failure or saturated queue
- **WHEN** 写入失败、后台任务异常或待处理队列已满
- **THEN** 明确报告对应失败；任务异常不阻塞后续已接纳请求，满载时不静默丢弃旧任务。

### Requirement: External pager transcripts have private owned temporary files
普通 Markdown 和 minimal ANSI 分页器会话临时文件 SHALL 从创建起采用 Unix 0600 权限，并将清理责任绑定到待处理请求和分页器调用的生命周期。

#### Scenario: Transcript creation or replacement
- **WHEN** 创建会话文件或替换尚未打开的分页器请求
- **THEN** 新文件包含完整正文，部分写入失败清理新临时文件，被替换请求的旧文件释放并删除。

#### Scenario: Pager request ends
- **WHEN** 分页器正常结束、挂起返回非重试错误或应用正常释放待处理请求
- **THEN** 释放拥有的临时文件并尝试删除，无需依赖成功路径的显式删除。

#### Scenario: Suspend retry
- **WHEN** 挂起超时且请求等待重试
- **THEN** 同一文件所有权随请求保留，重试期间正文仍可读取。

### Requirement: External pager failures remain visible after terminal restoration
外部分页器 SHALL 保留启动和退出结果，在终端恢复后通过当前屏幕模式可见的通知反馈失败。

#### Scenario: Pager cannot start
- **WHEN** 分页器可执行程序不存在或启动返回操作系统错误
- **THEN** 界面恢复后显示启动失败及原因，不把失败静默当作正常结束。

#### Scenario: Pager exits unsuccessfully
- **WHEN** 分页器返回非零退出状态或被信号终止
- **THEN** 界面恢复后显示失败状态，临时文件仍按请求所有权清理。

#### Scenario: Successful exit or pending handoff
- **WHEN** 分页器成功退出或终端挂起仍等待重试
- **THEN** 成功退出不新增失败提示；未启动的重试请求保持既有等待反馈，不报告进程失败。

### Requirement: External pager preserves quoted argument boundaries
PAGER SHALL 使用 shell 风格引号及转义进行参数分词，并直接调用可执行程序，不引入 shell 求值。

#### Scenario: Quoted executable and argument
- **WHEN** 程序路径或参数包含通过引号或转义表示的空格
- **THEN** 保留完整参数边界，追加的会话路径仍为独立参数。

#### Scenario: Invalid command
- **WHEN** 引号未闭合或解析后的程序名为空
- **THEN** 返回配置错误，通过已有分页器失败反馈显示，不尝试拆分后的其他程序。

#### Scenario: Literal syntax and less defaults
- **WHEN** 参数包含变量、命令替换或操作符文本，或程序是 less
- **THEN** 参数不进行 shell 求值；less 的既有 ANSI 与末尾定位参数保持，其他程序不添加这些参数。

### Requirement: Incremental transcripts restart after owner reload
Minimal 在途 transcript SHALL 在原 agent 重连时使旧分帧结果失效，等待 reload 结束后从最终正文重新构建，不输出暂存期间跳过条目形成的前缀。

#### Scenario: Reload spans a render frame
- **WHEN** 原 agent 正在 reload 且 transcript 尚未生成文件
- **THEN** 保留请求但不消费临时 staging 条目；期间新请求同样等待。

#### Scenario: Reload resolves between frames
- **WHEN** 完整 replay、cursor 成功或失败回滚在下次 pump 前完成
- **THEN** 旧前缀和 ID 失效，从最终正文的全部当前条目重新开始。

#### Scenario: Other view or agent changes
- **WHEN** 用户切换标签或其他 agent reload
- **THEN** 不改变原构建 owner，未 reload 的原构建继续推进。

### Requirement: Transcript viewing rejects incomplete initial history
首次会话历史加载未完成时，transcript SHALL 提示稍后重试，不将当前部分正文作为完整会话打开。

#### Scenario: Initial loading in any screen mode
- **WHEN** loading_replay 为 true 且不是 minimal 重连等待窗口
- **THEN** 不创建分页器文件或新分帧构建，显示加载提示。

#### Scenario: Initial loading completes
- **WHEN** 历史加载完成后再次请求 transcript
- **THEN** 按当前完整正文正常创建 Markdown 文件或 minimal 条目快照。

#### Scenario: Minimal reconnect remains pending
- **WHEN** minimal 原 agent 有活动 SessionReload
- **THEN** 保留既有等待和最终正文自动重建，不因首次加载保护丢弃请求。

### Requirement: Input diagnostics dumps are independent private files
每次 input recorder 导出 SHALL 创建独立文件，即使时间戳相同也不覆盖已有快照；Unix 从创建起 SHALL 使用 0600 权限。

#### Scenario: Repeated dump within one second
- **WHEN** 同一秒导出两份不同诊断快照
- **THEN** 返回两个不同路径，每份保持对应完整正文。

#### Scenario: Partial write or directory failure
- **WHEN** 写入、同步或创建目录失败
- **THEN** 返回错误，提交前新临时文件清理，已有快照保持不变。

### Requirement: Default scroll recordings use independent paths
默认滚动日志路径 SHALL 包含时间戳之外的独立标识，避免同秒创建的记录器复用默认文件。

#### Scenario: Same timestamp recorders
- **WHEN** 同一时间创建两个默认路径的记录器
- **THEN** 路径不同，两个记录器各自保留写入内容。

#### Scenario: Enabled recorder remains idle
- **WHEN** 生成默认路径并启用记录器但尚无记录
- **THEN** 不创建文件，保持首条记录触发创建的行为。

### Requirement: Scroll log status reflects recorder failure
滚动日志状态 SHALL 将已因 I/O 失败停用的记录器视为关闭，运行时切换 SHALL 可从此状态直接重新启用。

#### Scenario: Recorder fails
- **WHEN** 打开或写入失败使 recorder 进入 Disabled
- **THEN** 状态查询返回关闭，滚动输出不因诊断失败改变。

#### Scenario: Toggle after failure
- **WHEN** 失败后用户再次切换日志
- **THEN** 创建新的延迟打开记录器并返回新路径，无需先额外关闭一次；Pending/Open 仍正常切换为关闭。

### Requirement: Minimal mode renders the enabled FPS HUD
minimal 模式 SHALL 将已启用 FPS HUD 接入真实 draw hook 耗时采样，并在空间足够时展示现有统计。

#### Scenario: Enabled minimal frame
- **WHEN** HUD 开启且 live viewport 至少可容纳 HUD 两行和正文三行
- **THEN** 顶部显示 HUD，正文及光标布局使用剩余独立区域，不被覆盖。

#### Scenario: Disabled or tiny viewport
- **WHEN** HUD 关闭或空间不足
- **THEN** 不占用 HUD 行；关闭时不记录样本，输入区域优先保留。

#### Scenario: On-demand measurement
- **WHEN** minimal 已有绘制发生
- **THEN** 记录该绘制路径耗时，不增加空闲刷新循环，也不将后台 PTY 完成或屏幕刷新率宣称为采样结果。

### Requirement: External pager feedback preserves request origin
外部分页器请求 SHALL 在创建到挂起重试和完成之间保留原 agent/session 来源，失败和等待反馈不得写入后来切换到的其他会话正文。

#### Scenario: View changes before pager completion
- **WHEN** 原 root 或 child 会话请求分页器后用户切换视图，随后发生等待或失败
- **THEN** 会话通知绑定原匹配来源，其他会话正文不接收该通知。

#### Scenario: Origin is removed or rebound
- **WHEN** 反馈到达时原来源已移除或会话身份不再匹配
- **THEN** 不把通知写入新会话，通过应用级反馈保持失败可见。

#### Scenario: Suspend retry preserves the request
- **WHEN** 终端挂起超时并重试分页器
- **THEN** 文件所有权、ANSI 设置与原来源一同保留，重试不改用当前活动视图。

### Requirement: Clipboard hint metadata probes skip busy native readers
macOS 剪贴板提示元数据入口 SHALL 在原生粘贴读取占用串行锁时返回不可用，不等待该读取释放锁。

#### Scenario: Paste reader owns the native lock
- **WHEN** 图片提示尝试读取版本或类型，而原生剪贴板锁已被占用
- **THEN** 元数据探测立即跳过并返回未知，保留原生访问串行性。

### Requirement: Clipboard hint dedup commits classified versions only
图片提示轮询 SHALL 仅将具有有效分类版本的已处理结果用于去重，不将不可用分类视为确认无图片。

#### Scenario: Classification is temporarily unavailable
- **WHEN** cheap 探测看到新版本但分类返回未知
- **THEN** 不提交该版本，后续允许的轮询继续重试。

#### Scenario: Version changes between probe stages
- **WHEN** cheap 与非图片分类返回不同版本
- **THEN** 去重记录分类结果自身版本，不记录较早 cheap 版本。

### Requirement: Clipboard metadata snapshots reject observed version races
macOS 剪贴板元数据快照 SHALL 在类型分类前后读取版本，仅在版本一致且类型分类可用时返回有效版本与分类。

#### Scenario: Clipboard changes during classification
- **WHEN** 类型分类前后的版本不同
- **THEN** 返回未知结果，不将旧版本绑定到新类型，也不在该调用内循环重试。

#### Scenario: Types cannot be read
- **WHEN** 类型列表不可用
- **THEN** 返回未知，不能据此确认没有图片。

#### Scenario: Stable known metadata
- **WHEN** 前后版本一致且类型可用
- **THEN** 返回该版本及共享类型规则的图片分类，保持文件 URL 优先规则。

### Requirement: Clipboard image fallback owns isolated private files
macOS AppleScript 图片回退 SHALL 为每次调用分配独立私有临时目录，并持有到脚本执行和图片读取完成。

#### Scenario: Concurrent fallback requests
- **WHEN** 两个调用分别读取图片
- **THEN** 使用不同目录与文件路径，不能覆盖或清理另一调用的产物；Unix 目录权限为 0700。

#### Scenario: Fallback completes or fails
- **WHEN** 调用正常返回、无图片、读取失败或脚本返回错误
- **THEN** 释放该调用的目录所有者并尝试清理全部残留文件，不依赖仅成功分支删除选中文件。

### Requirement: Clipboard AppleScript paths are data arguments
macOS 剪贴板图片脚本 SHALL 通过 osascript 参数接收路径，不将路径插入 AppleScript 源码。

#### Scenario: Special characters in a path
- **WHEN** 图片或临时目录路径包含空格、双引号、反斜杠、换行或 Unicode
- **THEN** 路径作为一个参数保留，字符不改变脚本结构。

#### Scenario: Read and write image scripts
- **WHEN** 调用图片读取、附件读取或图片写入脚本
- **THEN** 统一使用参数边界传递路径，保持既有类型优先和临时文件生命周期。

### Requirement: Interactive doctor collection stays off the UI thread
TUI doctor 报告及修复前采集 SHALL 在受控后台执行，不在 dispatcher 等待 tmux 子进程或文件扫描。

#### Scenario: A diagnostic probe is slow
- **WHEN** 用户请求报告、修复列表或具体修复，某个探测尚未完成
- **THEN** dispatcher 已返回，UI 可继续处理输入，采集并发保持有限。

#### Scenario: Diagnostic origin changes
- **WHEN** 采集完成时原会话已移除、被替换或重新绑定到其他会话
- **THEN** 不将旧报告或修复预览提交到新会话。

#### Scenario: Read-only report and explicit fix
- **WHEN** 报告或修复采集完成
- **THEN** 纯报告不修改配置，具体修复继续经过原有预览和确认流程。

### Requirement: Tmux diagnostic output is bounded
共享 tmux 查询 SHALL 对 stdout 和 stderr 分别限制64 KiB，不将超限截断结果作为有效诊断值。

#### Scenario: A pipe exceeds its limit
- **WHEN** 任一管道超过64 KiB
- **THEN** 返回输出超限错误，等待中的进程树被终止并回收，不继续无限收集。

#### Scenario: Output fits the limit
- **WHEN** 输出不超过每流限额且进程在期限内完成
- **THEN** 保留全部输出并按原有规则解析，退出后管道清理窗口保持。

### Requirement: Doctor SSH fixes honor shell config directories
SSH自动修复 SHALL 使用请求中可见的ZDOTDIR选择zsh配置，使用非空XDG_CONFIG_HOME选择fish配置；预览、写入和后置检查 SHALL 使用同一目标。未设置覆盖时保持默认。

#### Scenario: Custom shell config directory
- **WHEN** 当前shell为zsh且设置安全绝对ZDOTDIR，或为fish且设置安全绝对非空XDG_CONFIG_HOME
- **THEN** 分别使用该目录下.zshrc或fish/config.fish，不写入HOME默认路径。

#### Scenario: Unsafe relevant override
- **WHEN** 相关覆盖不满足现有安全绝对目录约束
- **THEN** 规划明确拒绝，不悄悄改写默认文件。

#### Scenario: Default or irrelevant override
- **WHEN** 覆盖未设置、fish的XDG为空，或变量不适用于当前shell
- **THEN** 按当前shell默认路径或其相关覆盖规划，无关变量不改变目标。

### Requirement: Tmux reload guidance distinguishes reattachment
诊断与修复提示 SHALL 要求显式重新加载配置以应用到运行中的tmux服务器，不将客户端detach/reattach描述为配置重载的替代方式。Grow SHALL 保持不自动执行重载。

#### Scenario: Persistent tmux fix completed
- **WHEN** 显示tmux修复预览、结果或诊断建议
- **THEN** 指向source-file重载，必要的客户端重连作为重载后的独立步骤。

#### Scenario: Path cannot be safely shown as a command
- **WHEN** 文件路径不能安全显示为shell命令
- **THEN** 提示手动加载变更文件，不宣称重新连接即可激活配置。

### Requirement: Standalone doctor checks the selected shell target
独立doctor报告的SSH已配置判定 SHALL 复用修复规划使用的shell配置目录解析。

#### Scenario: Custom target configured
- **WHEN** 自定义zsh/fish配置目标中已包含有效托管alias
- **THEN** 报告按该目标判定，不因HOME默认文件缺失而重复报错。

#### Scenario: Only the inactive default target is configured
- **WHEN** 显式配置目录指向的文件未配置，但HOME默认文件有alias
- **THEN** 不把默认文件状态冒充实际目标的已配置状态。

### Requirement: Tmux fix targets have explicit provenance
tmux自动修复 SHALL 将选择后的配置目标固定用于诊断、预览、写入和重载提示；无法确定目标时 SHALL 提供显式路径选择方式，不静默改写猜测的默认文件。

#### Scenario: Explicit custom target
- **WHEN** 用户为tmux修复指定合法配置目标
- **THEN** 所有阶段使用该目标，保持已有确认与事务检查。

#### Scenario: Ambiguous server configuration evidence
- **WHEN** 配置来源查询不可用、为空或无法无歧义确定目标
- **THEN** 说明无法自动确定并要求显式目标，不把逗号列表任一项或HOME默认文件当成已证实来源。

#### Scenario: Consistent Byobu target
- **WHEN** Byobu修复选择有效自定义配置目录
- **THEN** 诊断与写入使用同一目标，不再显示另一个固定默认路径。

### Requirement: Doctor surfaces share configured SSH status
CLI与TUI doctor报告 SHALL 使用同一当前shell配置目标判定SSH托管alias状态。

#### Scenario: Local managed alias exists
- **WHEN** 本地当前shell目标含有效托管SSH alias
- **THEN** 两种报告均移除重复的SSH配置建议，不把持久化状态当作实时路由探测。

#### Scenario: Target not configured or session remote
- **WHEN** 当前目标未配置，或报告来自SSH/VS Code Remote
- **THEN** 不用其他目标或远端shell配置隐藏本地SSH配置建议。

### Requirement: Clipboard image scripts have bounded process lifetimes
macOS附件和图片AppleScript调用 SHALL 限制执行为5秒、stdout和stderr各1MiB，超限不得作为有效结果。已有进程组 SHALL 在调用结束时回收，输出收尾 SHALL 有期限。

#### Scenario: Script hangs or floods output
- **WHEN** 图片或附件脚本超过执行时限或任一输出限额
- **THEN** 返回错误并终止进程组，不继续无限收集输出。

#### Scenario: Leader exits with descendants holding pipes
- **WHEN** 脚本leader退出但后代仍持有管道
- **THEN** 回收拥有的进程组，管道收尾最多额外等待300ms。

#### Scenario: Normal script result
- **WHEN** 脚本在预算内结束
- **THEN** 保留完整stdout/stderr和退出状态，既有结果解析与错误报告继续有效。

#### Scenario: Process group cleanup fails
- **WHEN** 操作系统拒绝进程组清理
- **THEN** 返回清理错误，不宣称成功；已有执行失败原因同时保留。

### Requirement: macOS clipboard encoded images have a read budget
macOS 剪贴板图片 SHALL 经由 `osascript` 子进程和私有临时文件传输。Grow 对编码数据的实际读取 SHALL 限制为最多 50,000,001 字节，并拒绝超过 50,000,000 字节的结果；空结果保持无图片语义。该边界隔离 Grow 进程免受 AppKit `dataForType:` 图片物化分配影响，但不限制 `osascript`/AppKit 子进程内存、图片写入临时文件前的磁盘用量或图片解码内存。元数据探测仍可通过原生 AppKit 读取 `changeCount` 与 `types`，不得读取图片数据。

#### Scenario: Native image exceeds the budget
- **WHEN** the pasteboard advertises an image whose encoded data exceeds 50,000,000 bytes
- **THEN** Grow SHALL NOT request image data through `dataForType:` and SHALL route the explicit image read through `osascript`; the helper-process allocation is outside the Grow-process memory boundary.

#### Scenario: Fallback image file exceeds the budget
- **WHEN** AppleScript writes an encoded image larger than 50,000,000 bytes to its transfer file
- **THEN** Grow reads at most 50,000,001 bytes, returns an error, and cleans up the file through the owned private temporary directory; the oversized result is not treated as an empty image.

#### Scenario: Image fits the budget
- **WHEN** encoded image data is non-empty and no larger than 50,000,000 bytes
- **THEN** Grow returns the full encoded data with the existing MIME/type priority through the AppleScript transfer path.

#### Scenario: Image data is acquired
- **WHEN** `get_image` or `get_attachments` reads an explicit image paste
- **THEN** image bytes are acquired by the `osascript` subprocess and Grow does not call `NSPasteboard dataForType:`; native metadata probes remain data-free.

### Requirement: Clipboard RGBA encoding validates input shape
剪贴板RGBA编码 SHALL 在编码和输出分配前验证非零宽高、u32尺寸可表示性、宽高乘4可表示性及精确字节长度；无效输入返回错误，不因尺寸截断、整数溢出或编码器长度断言panic。

#### Scenario: Invalid dimensions or byte count
- **WHEN** 宽高为零、尺寸或长度计算不可表示，或buffer过短/过长
- **THEN** 返回明确错误，不调用PNG编码器。

#### Scenario: Valid RGBA input
- **WHEN** 尺寸有效且buffer字节数恰好为宽乘高乘4
- **THEN** 保持PNG编码并保留像素内容。

### Requirement: Image file URIs preserve literal path bytes
图片附件file URI SHALL 通过标准file-path URL转换生成与解析，百分号只解码一次；不在literal路径和解码路径之间猜测。

#### Scenario: Literal percent and reserved characters
- **WHEN** 图片文件名含字面%20、%2F、空格、#、?或Unicode
- **THEN** URI往返保留同一路径，去重不把不同文件合并。

#### Scenario: URI is not a plain local file identity
- **WHEN** 输入非file URI，或带query/fragment
- **THEN** 不将其当成本地图片规范路径用于去重。

### Requirement: Dropped image reads have an encoded byte budget
拖拽及路径粘贴图片入口 SHALL 在图片识别前限制编码数据为50,000,000字节，实际最多读取预算加1字节；打开的来源必须是普通文件。

#### Scenario: Oversized or growing image file
- **WHEN** 文件长度或实际读取超过预算
- **THEN** 不生成图片附件，按既有规则保留普通文件路径回退。

#### Scenario: Valid image within budget
- **WHEN** 普通图片文件非空且未超限
- **THEN** 保留原有图片识别、维度和数据；合法符号链接拖入语义保持。

### Requirement: Drop batches bound retained image bytes
The shared drop classifier SHALL retain at most 50,000,000 encoded image bytes per paste. The existing per-file read limit SHALL continue to bound the candidate being examined before aggregate admission.

#### Scenario: Batch exceeds the retained budget
- **WHEN** another valid image would exceed the per-paste retained byte allowance
- **THEN** return no classified entries for the whole paste, allowing existing text fallback rather than delivering a partial batch.

#### Scenario: Exact budget with ordinary paths
- **WHEN** image bytes exactly fill the allowance and other entries are ordinary paths
- **THEN** preserve all entries in source order, without charging path text as image bytes.

### Requirement: Dashboard preserves mixed drop paths

Dashboard's explicit new-session composer SHALL insert recognized image and ordinary-file drop entries in source order for bracketed paste, paste-key text, and deferred file URL completion. Selection and read-only preview SHALL NOT become clipboard recipients or answer pending interactions. Search query SHALL remain a separate text-only owner.

#### Scenario: Image and ordinary file share a paste
- **WHEN** a recognized batch contains an image and an ordinary file path
- **THEN** attach the image and insert the ordinary path as text in the new-session composer, without dropping that path through image-only filtering.

#### Scenario: Image cap does not suppress file text
- **WHEN** the new-session composer rejects an image because its attachment cap is reached and the batch also contains an ordinary path
- **THEN** keep the existing image rejection feedback and still insert the ordinary path.

#### Scenario: Explicit file URL cannot be loaded as an image
- **WHEN** the shared classifier recognizes an explicit file URL as an ordinary path, including a missing image file
- **THEN** insert that path as text and report successful handling without adding an image attachment.

#### Scenario: Question and stale target guards
- **WHEN** a selected read-only preview has a pending Question or changes while a composer clipboard probe is in flight
- **THEN** completion remains bound to the original new-session composer, never answers the preview's question, and preserves the existing discard rules if that actual composer target became stale; search admits query text without attachments.

### Requirement: Deferred file URLs survive classification miss
Agent and Dashboard clipboard completion SHALL preserve non-empty unclassified file URLs as text after a successful no-raster probe when the source has no non-whitespace original text.

#### Scenario: No original text and no classified attachments
- **WHEN** a successful file URL probe yields no classified entries and original text is missing, whitespace-only or unreadable
- **THEN** insert the raw URL text once and report its insertion result instead of treating the clipboard as empty.

#### Scenario: Original text or classified entries exist
- **WHEN** original non-whitespace text exists or file classification already produced a handled/rejected result
- **THEN** keep existing insertion behavior without additionally inserting raw URL fallback text.

#### Scenario: Probe or target is not admissible
- **WHEN** the attachment probe failed, was dropped, persistence failed, or existing question/stale target guards reject the completion
- **THEN** do not insert URL fallback text.

### Requirement: Kitty image conversion bounds source pixels
Grow SHALL require nonzero dimensions and at most 16,000,000 source pixels before converting non-PNG image bytes for Kitty overlays, including the macOS sips backend.

#### Scenario: Conversion source exceeds pixel budget
- **WHEN** a non-PNG source header exceeds the pixel allowance or has invalid dimensions
- **THEN** return no converted preview bytes before invoking a conversion backend, preserving the original attachment bytes.

#### Scenario: Valid conversion and direct transmission
- **WHEN** source dimensions fit the conversion budget or the protocol directly transmits encoded data
- **THEN** retain existing backend selection and direct-transmission behavior; this limit does not claim to bound terminal-side decode memory.

### Requirement: Sips conversion owns private temporary files
Sips conversion SHALL keep source and output files within a unique owned temporary directory with Unix mode 0700, and release that directory on ordinary success and failure exits.

#### Scenario: Conversion fails before or after process creation
- **WHEN** source creation/write, command launch, conversion status or output retrieval fails
- **THEN** release the owned directory and its files rather than relying on reaching per-file cleanup statements.

#### Scenario: Independent successful conversions
- **WHEN** separate conversions create workspaces and produce output
- **THEN** use distinct private directories, return the output bytes and release each workspace independently.

### Requirement: Sips converter has an owned execution deadline
The spawned sips converter SHALL have a 10-second execution deadline and an independently owned process group. Ordinary completion, timeout and wait failure SHALL attempt group cleanup before returning to conversion-file cleanup.

#### Scenario: Converter stalls
- **WHEN** the spawned converter does not exit within its execution allowance
- **THEN** report timeout, kill the owned group and reap the direct child before releasing its conversion scope.

#### Scenario: Leader exits with descendants
- **WHEN** the converter leader exits but members of its owned group remain
- **THEN** terminate the remaining group before returning its exit status.

#### Scenario: Cleanup fails
- **WHEN** process cleanup fails for a reason other than an already-gone Unix group
- **THEN** report the cleanup failure rather than presenting conversion as successfully cleaned up.

### Requirement: Sips output reads have an encoded budget
Sips output loading SHALL accept only non-empty regular-file data of at most100,000,000 bytes and consume at most that allowance plus1 byte. Unix output opening SHALL reject symlinks and avoid blocking on FIFOs.

#### Scenario: Empty oversized or unreadable output
- **WHEN** output is empty, too large or unreadable
- **THEN** reject the sips result, release its owned temporary directory and retain existing conversion fallback behavior.

#### Scenario: Exact budget and growth after metadata
- **WHEN** actual bytes exactly fit the allowance or exceed it after metadata checking
- **THEN** preserve exact-fit data, or reject after consuming at most allowance plus1, respectively.

### Requirement: Sips process failures identify their stage
Sips process errors SHALL identify startup, group attachment, wait or cleanup stages while retaining the original error kind and diagnostic text.

#### Scenario: Process startup fails
- **WHEN** spawning or its detach/pre-exec hook fails
- **THEN** report startup-stage context with the underlying error rather than an unattributed OS error.

#### Scenario: Process ownership or cleanup fails
- **WHEN** attachment, waiting or cleanup reports an error
- **THEN** include the failing stage without suppressing errors or changing existing recovery behavior.

### Requirement: Prompt image viewer loading is deferred
Opening an image viewer from a prompt image SHALL return a loading viewer without performing image-file reads or image conversion on the input thread, and use the existing background completion pipeline for both encoded-memory and durable-file sources.

#### Scenario: Real prompt image interaction
- **WHEN** the user opens an image chip that has memory bytes or a durable source path
- **THEN** preserve its display number and enqueue owned background loading using the requesting terminal protocol.

#### Scenario: Viewer closes or reopens before completion
- **WHEN** a background result belongs to an older opening, even of the same attachment
- **THEN** discard it through owner/target validation instead of replacing the current viewer.

#### Scenario: Background source fails
- **WHEN** source reading or decoding fails
- **THEN** settle the current loading viewer through existing failure handling without blocking input on that work.

### Requirement: Background image viewer source bytes are bounded
The background image viewer loader SHALL admit only non-empty sources up to50,000,000 encoded bytes, checking memory length before copying and consuming at most allowance plus1 byte from files.

#### Scenario: Source exceeds allowance
- **WHEN** memory length, file metadata or actual file bytes exceed the allowance
- **THEN** return a failed load before decoding/conversion, preserving existing viewer failure completion handling.

#### Scenario: Valid file or memory source
- **WHEN** source bytes exactly fit the allowance and contain a valid image
- **THEN** retain source data and existing protocol conversion behavior for both representations, including valid symlink file sources.

#### Scenario: Special file or growing source
- **WHEN** an opened source is not a regular file or its content grows beyond the allowance
- **THEN** reject it; Unix FIFO opening must not block, and actual reading stops at allowance plus1.

### Requirement: Slash MRU writes own unique temporary files
Each slash MRU snapshot write SHALL own a unique temporary file in the destination directory and publish a complete snapshot by atomic replacement. Failure cleanup SHALL not remove another writer's temporary path.

#### Scenario: Concurrent snapshot writers
- **WHEN** independent writers publish snapshots to the same MRU destination
- **THEN** each write uses its own temporary file and the resulting file contains one complete snapshot, with existing last-writer-wins semantics.

#### Scenario: Legacy temporary path exists or publication fails
- **WHEN** the old fixed temporary path already exists or destination replacement fails
- **THEN** do not overwrite/remove the unrelated fixed path, and clean only the failing writer's owned temporary file.

### Requirement: Slash MRU loading bounds encoded input
Slash MRU loading SHALL accept only regular files with at most 1,048,576 encoded bytes, check metadata on the opened handle, and read at most the allowance plus one byte. Rejected reads SHALL complete initialization with persistence disabled for that store, without overwriting the source.

#### Scenario: File exceeds allowance or grows during reading
- **WHEN** the opened file is too large or a bounded read observes more than the allowance
- **THEN** loading rejects the bytes before JSON parsing and subsequent command use does not produce a persistence snapshot

#### Scenario: Special file on Unix
- **WHEN** the MRU path points to a FIFO without a writer or another non-regular file
- **THEN** loading rejects it without waiting for a FIFO writer and disables persistence

#### Scenario: Normal and missing stores
- **WHEN** a regular file, including a symbolic-link target, contains valid JSON within the allowance
- **THEN** its entries load with the existing 256-entry retention policy
- **WHEN** the path is absent
- **THEN** an empty initialized store remains eligible for persistence

### Requirement: Slash MRU background writes coalesce pending snapshots
Slash MRU persistence SHALL retain at most one pending complete snapshot in addition to a snapshot being written. New submissions SHALL replace the pending snapshot, and queueing SHALL not wait for disk IO or notification capacity. An unavailable writer SHALL return failure to the controller for its existing dirty-state retry instead of writing synchronously.

#### Scenario: Slow writer receives multiple updates
- **WHEN** multiple complete snapshots arrive before the worker takes pending work or while it writes a previous snapshot
- **THEN** only the latest pending snapshot remains and the worker can publish it after the current write finishes

#### Scenario: Writer unavailable
- **WHEN** the background writer cannot start or its notification receiver is disconnected
- **THEN** persistence reports failure without writing the file on the submitting thread and the controller retains dirty state for a future command

### Requirement: History search submission does not wait for worker capacity
History search SHALL retain a coalesced latest pending request and submit updates without waiting for worker queue capacity. Closing its daemon SHALL not wait for notification capacity or ongoing matching. Drop SHALL signal cooperative cancellation of the active request, and the worker SHALL observe that signal between per-item history conversion, scoring, and highlight-index operations, abandoning the request without publishing partial results. A query request SHALL retain at most 100 scored candidates while scanning the corpus, then order those candidates by descending score; the best match SHALL remain last in the rendered result list. A single conversion, scoring, or index operation is indivisible and may finish after Drop returns.

#### Scenario: Worker is busy while inputs accumulate
- **WHEN** item refreshes and queries arrive before the worker can process pending work
- **THEN** submissions return without waiting for channel capacity and the next request retains the latest item refresh with its latest following query

#### Scenario: Closing with pending work
- **WHEN** the history search daemon is dropped while work is pending
- **THEN** stop takes precedence over pending work without blocking the UI on channel capacity

#### Scenario: Closing during active matching
- **WHEN** the history search daemon is dropped while a score, highlight-index operation, or result sort is in progress
- **THEN** Drop returns without waiting for that operation, and the worker abandons the request after the current operation completes without publishing partial results

#### Scenario: Closing during item preprocessing
- **WHEN** the history search daemon is dropped while history items are being converted for matching
- **THEN** Drop returns without waiting for the current conversion, the worker abandons preprocessing after that operation, and no partial item set is published

#### Scenario: Query matches exceed the visible result limit
- **WHEN** more than 100 history items match a query
- **THEN** matching retains only the 100 highest-scoring candidates, orders them from lower to higher score for rendering, and keeps the best match last

### Requirement: History search accepts only current request results
History search SHALL identify results by the originating request and expose only results matching the latest submitted request. Submitting a query or item refresh SHALL invalidate previously selectable results immediately.

#### Scenario: Reopen or change query before completion
- **WHEN** an older request completes after reopening or submitting a newer query
- **THEN** its results cannot be displayed or selected, while the current request result can be applied once

#### Scenario: Item refresh retains navigation intent
- **WHEN** items refresh and the same query is resubmitted after manual navigation
- **THEN** stale results are hidden while waiting and the retained selection index is clamped to current results without resetting the existing navigation intent

### Requirement: Local draft recovery bounds source reads
Local draft recovery SHALL accept only regular file sources, read at most 262,145 bytes, and reject actual content above 262,144 bytes before JSON parsing. Oversized regular files SHALL follow the existing quarantine policy. Immediately before quarantine rename, recovery SHALL verify that the active path still resolves to the source entity opened for validation. If that check observes a replacement, recovery SHALL leave the replacement at the active path and SHALL NOT move or remove it as quarantine for the opened source.
Quarantine publication SHALL fail without replacing an existing quarantine entry.

#### Scenario: File grows after metadata observation
- **WHEN** a draft grows beyond the byte allowance after opening and metadata inspection
- **THEN** bounded reading detects the extra byte and quarantines the draft without restoring its content

#### Scenario: Special file source
- **WHEN** the draft path opens a non-regular file, including a Unix FIFO without a writer
- **THEN** loading returns an error without waiting for a FIFO writer or moving the special file into quarantine

#### Scenario: Regular file at allowance
- **WHEN** valid draft JSON including trailing whitespace exactly fits the allowance, including through a regular-file symlink
- **THEN** recovery preserves the existing record validation and restoration behavior

#### Scenario: Draft path is replaced before quarantine identity check
- **WHEN** recovery reads an invalid or oversized draft from an opened file and the active path is replaced with a different valid draft before the final quarantine identity check
- **THEN** the replacement remains at the active path, is not moved into quarantine, and is not removed

#### Scenario: Quarantine name collides
- **WHEN** a generated quarantine name already belongs to an existing entry
- **THEN** recovery preserves that entry and retries with another name

### Requirement: Local draft records contain at most one prompt source
Local draft validation SHALL reject records containing both composer and staged_prompt, including empty values. Invalid writes SHALL not replace or remove an existing record; invalid loaded records SHALL follow quarantine policy and SHALL not restore either prompt or its deferred behavior.

#### Scenario: Two prompt sources on disk
- **WHEN** a record contains both composer and staged_prompt
- **THEN** loading quarantines it instead of selecting one prompt silently

#### Scenario: Conflicting write has no payload
- **WHEN** both prompt fields are present but empty
- **THEN** validation rejects the write before the empty-record deletion path

#### Scenario: One supported prompt source
- **WHEN** only composer or only staged_prompt is present and otherwise valid
- **THEN** existing draft persistence and local-only recovery remain available

### Requirement: Closed agent drafts release only recoverable runtime state
When the last agent owning a local draft key closes, the runtime SHALL checkpoint pending content and release clean routing/load/cache state without deleting its saved draft. Failed checkpoints SHALL retain the latest content and respect retry backoff.

#### Scenario: Reopen a saved session draft
- **WHEN** a session is closed and later reopened under a new AgentId
- **THEN** its saved local draft is restored instead of being skipped by an obsolete loaded marker

#### Scenario: Checkpoint fails before reopen
- **WHEN** closing cannot save the latest draft and that key is reopened
- **THEN** retained latest content remains recoverable and is not replaced by stale disk content or an empty composer

#### Scenario: Shared draft ownership
- **WHEN** one agent closes while another agent still owns the same key
- **THEN** shared draft runtime state is not retired prematurely

### Requirement: Local draft invalidation retries without restoring stale content
Within a running pager, failed local draft invalidations SHALL retain per-key retry intent with backoff, including after agent closure or session binding. Pending invalidation SHALL prevent stale disk content from being restored. A newly captured valid draft with payload SHALL supersede the pending invalidation for its key.

#### Scenario: Prompt ownership transfers while deletion fails
- **WHEN** an ACP prompt RPC transfers ownership and removal fails for its current or session draft key
- **THEN** retain and retry each failed deletion without treating old content as recoverable or blocking the RPC on successful deletion

#### Scenario: Repeated unsupported input
- **WHEN** capture continues to reject the same current input while deletion is pending
- **THEN** preserve a future retry deadline without per-tick deletion attempts or postponing it on every sync

#### Scenario: New draft supersedes removal
- **WHEN** valid new content is captured for a key with pending invalidation
- **THEN** cancel that key's old deletion intent so its retry cannot remove the new draft

#### Scenario: Binding or reopening with pending deletion
- **WHEN** an invalidated key loses its agent owner or binds from cwd to session before removal succeeds
- **THEN** keep deletion obligations for the original keys and do not restore or migrate their stale content into the new composer

### Requirement: Export path completion bounds directory enumeration
Export path completion SHALL inspect at most1,000 directory iterator results per request, counting hidden entries and read errors toward that limit, and SHALL return at most100 visible suggestions.

#### Scenario: Directory contains mostly hidden entries or errors
- **WHEN** directory iteration yields hidden names or failed entries before visible files
- **THEN** those results consume the enumeration budget and the iterator is not advanced beyond1,000 results

#### Scenario: Normal visible entries
- **WHEN** visible files and directories occur within the budget
- **THEN** existing prefix insertion, directory suffixes and directory-first sorting remain intact

### Requirement: Scroll recorder rejects special file targets
The scroll recorder SHALL accept only regular file targets, checking the opened handle before truncation. Unix FIFO opening SHALL not wait for a reader. Rejected targets SHALL use the existing disabled-recorder failure state.

#### Scenario: FIFO target
- **WHEN** an explicit scroll-log target is a FIFO, with or without a reader
- **THEN** first recording fails without waiting for a FIFO peer and disables recording without writing JSONL to that pipe

#### Scenario: Existing regular target
- **WHEN** the target is a regular file or a symbolic link to one
- **THEN** preserve lazy opening and replacement of previous file contents on first record

### Requirement: Scroll recording bounds each capture by complete lines
Each scroll recorder SHALL accept at most67,108,864 encoded bytes including newline separators. It SHALL check capacity before each line, preserve previously accepted complete lines, flush buffered content when stopping for the limit, and report inactive without automatic rotation.

#### Scenario: Exact limit or next line exceeds capacity
- **WHEN** a line exactly exhausts the allowance or the next complete line would exceed it
- **THEN** recording stops at a complete-line boundary and previously accepted buffered lines are flushed

#### Scenario: First line cannot fit
- **WHEN** the first line exceeds the allowance
- **THEN** disable before opening or truncating the target

#### Scenario: Restart recording
- **WHEN** recording is toggled on again after its budget was exhausted
- **THEN** the newly constructed recorder receives a fresh allowance without removing prior capture files

### Requirement: Input diagnostic dumps describe the input owner
Input diagnostic recording and dumping SHALL describe the agent view that owns the inspected input surface, including child views and dashboard-attached sessions. Diagnostic routing SHALL not change the business action produced by the key event and SHALL preserve printable-character redaction.

#### Scenario: Child composer handles input
- **WHEN** a key is delegated to a child view and a dump is requested from that surface
- **THEN** diagnostic session and textarea metadata correspond to that child rather than the parent composer

#### Scenario: Parent intercepts input
- **WHEN** a parent overlay or close action consumes input before child delegation
- **THEN** its diagnostic observation is not attributed to an unchanged child textarea

#### Scenario: Dashboard attached surface
- **WHEN** an input dump action targets a dashboard-attached session
- **THEN** a nonempty diagnostic snapshot can be produced for that surface instead of silently returning because the top-level view is the dashboard

### Requirement: Pager log dispatch preserves initialized ownership
Pager log forwarding SHALL use its successfully initialized transport and runtime independently of the calling thread. It SHALL retain no more than 256 pending entries or 1 MiB of their encoded content, reject an entry whose encoded content exceeds 64 KiB before materializing a full encoding, and forward accepted entries in FIFO batches no larger than 16 entries or 256 KiB through one sender. Flush before initialization SHALL preserve accepted buffered entries within these limits. Repeated initialization SHALL not create another sender. New over-budget entries SHALL be dropped without displacing accepted entries or affecting session state.

#### Scenario: Plain thread dispatch
- **WHEN** a thread without an entered Tokio runtime emits a flushable log batch after initialization
- **THEN** forwarding uses the initialization runtime instead of discarding the batch because the producer lacks a runtime.

#### Scenario: Flush before initialization
- **WHEN** buffered entries exist and a flush is requested before sender initialization
- **THEN** accepted entries remain available to the eventual initialized forwarder within the pending budget.

#### Scenario: Repeated initialization
- **WHEN** initialization is called after a forwarder is already installed
- **THEN** the existing owner is retained without starting another sender.

#### Scenario: Slow peer or oversized entry
- **WHEN** producers exceed a pending count/byte budget before initialization or while the peer holds an acknowledgement, or submit one oversized encoded entry
- **THEN** new over-budget entries are dropped while accepted entries retain their order; pending plus one in-flight batch remains bounded.

### Requirement: Pager log flush has a bounded delivery wait
An initialized Pager `flush_blocking` SHALL wait for all entries accepted before the call to settle through its one sender, including earlier batches already removed from the pending queue. Its total local wait SHALL stop after two seconds if ACP acknowledgement has not completed. Acknowledged, failed or timed-out sends SHALL not be retried by this forwarder; settlement SHALL NOT claim remote persistence or cancellation of already enqueued remote processing.

#### Scenario: Peer retains acknowledgement
- **WHEN** the peer holds a log notification without acknowledging it, including one dispatched before `flush_blocking`
- **THEN** the flush releases its local wait after the two-second budget without treating the earlier batch as delivered.

#### Scenario: Peer acknowledges or disconnects
- **WHEN** all prior accepted log batches are acknowledged or their channel fails
- **THEN** flush completes without waiting for the deadline.

#### Scenario: Earlier batch remains in flight
- **WHEN** a count-triggered or periodic batch is in flight and another entry is accepted before shutdown flush
- **THEN** flush does not complete until the earlier batch and the later accepted entry both settle, unless its two-second wait expires.

#### Scenario: Concurrent flushes
- **WHEN** two callers flush the same accepted frontier while its batch awaits acknowledgement
- **THEN** both wait for the same settlement without duplicating the batch.

### Requirement: Recap admission reflects command enqueue
An enabled recap request SHALL report acceptance only after its session command is queued. A closed command channel SHALL produce an ACP error for manual and automatic requests instead of an accepted response.

#### Scenario: Closed session actor channel
- **WHEN** the recap session exists but its command receiver is closed
- **THEN** recap admission returns an ACP error rather than claiming a recap was queued

#### Scenario: Live session actor channel
- **WHEN** the recap command is successfully enqueued
- **THEN** admission returns success and preserves the requested auto flag

### Requirement: Pager consumes recap admission outcomes
Pager SHALL await an asynchronous recap only after a valid accepted extension response. Disabled, rejected or invalid admission responses SHALL clear manual recap progress through the requesting session's failure path. Automatic failures SHALL remain silent and SHALL not clear a manual request's progress.

#### Scenario: Feature disabled after initialization
- **WHEN** shell responds to a manual recap with result.disabled=true
- **THEN** pager clears that session's manual progress rather than waiting for a recap notification

#### Scenario: Valid accepted response
- **WHEN** the extension response confirms ok=true and does not disable recap
- **THEN** manual progress remains until the asynchronous result arrives

#### Scenario: Automatic admission fails
- **WHEN** an automatic recap response is disabled, rejected or invalid
- **THEN** pager does not show a toast or clear existing manual progress

### Requirement: Replayed recaps do not settle current feedback
Pager SHALL restore historical recap blocks without marking the current away period satisfied or clearing current manual recap progress. Live recap notifications SHALL retain their existing feedback behavior.

#### Scenario: Historical recap restored
- **WHEN** an admitted replay contains an automatic or manual recap
- **THEN** its block is restored while current automatic eligibility and manual progress remain unchanged

#### Scenario: Live recap received
- **WHEN** a live recap is displayed
- **THEN** it marks the away period satisfied and clears manual progress only for a manual recap

### Requirement: Automatic recap bookkeeping is session scoped
Within an away period, showing a recap or attempting automatic recap for one session SHALL not suppress another session's eligibility. Polling and focus-return eligibility SHALL use the active root session identity. A new away period SHALL reset all session recap bookkeeping while retaining the existing timing thresholds. Each automatic request SHALL carry the owning away-period ID, and its successful live notification SHALL echo that ID. Pager SHALL display and count a live automatic recap only when the ID matches its current away period. A replayed recap SHALL restore display without changing current eligibility; manual recap behavior SHALL remain independent of this automatic request identity.

#### Scenario: Background result arrives
- **WHEN** a live recap is displayed for a background session in the current away period
- **THEN** only that session's shown state is consumed

#### Scenario: Another session is in backoff
- **WHEN** one session has recently attempted automatic recap
- **THEN** the retry delay applies only to that session

#### Scenario: New away period
- **WHEN** focus is lost for a new away period
- **THEN** prior per-session shown and retry state is cleared, and a new ID is minted

#### Scenario: Old automatic result arrives in a new away period
- **WHEN** an automatic recap for away period A arrives live after period B has begun
- **THEN** Pager does not display the A result or mark B shown, and B remains eligible under its own backoff

#### Scenario: Current automatic result arrives after focus return
- **WHEN** a recap for the current away period arrives after focus returns but before another focus loss
- **THEN** Pager may display it if the session remains eligible and counts it against that period

#### Scenario: Historical or manual recap
- **WHEN** a historical recap is replayed or a manual recap is produced
- **THEN** replay affects only display, and manual feedback follows the manual path without requiring an away-period ID

### Requirement: Hidden announcement state commits complete snapshots
Hidden announcement state persistence SHALL publish complete canonical snapshots without truncating the current destination during preparation. A failed commit SHALL propagate failure to the pager persistence result and clean up only its own temporary artifacts.

#### Scenario: Snapshot write succeeds
- **WHEN** a hidden-ID snapshot is committed
- **THEN** the destination contains a complete canonical hidden_ids document

#### Scenario: Preparation fails
- **WHEN** writing or preparing the replacement fails before publication
- **THEN** the prior committed destination is preserved and failure is reported

### Requirement: Hidden announcement state has bounded IO admission
Hidden announcement state loading SHALL accept only ordinary files containing at most1,048,576 encoded bytes and SHALL check both metadata and actual bytes read. Rejected input SHALL leave all announcements visible without modifying the source. Persistence SHALL reject snapshots exceeding the same limit before replacing existing state.

#### Scenario: Oversized or special source
- **WHEN** the state source exceeds the byte limit or is not an ordinary file
- **THEN** loading yields no hidden IDs without modifying the source; Unix FIFO admission does not wait for a writer

#### Scenario: Source exceeds its observed size
- **WHEN** actual bytes read exceed the allowance despite an earlier acceptable metadata observation
- **THEN** the bounded reader rejects before parsing more than allowance plus one bytes

#### Scenario: Oversized snapshot write
- **WHEN** an encoded hidden-state snapshot exceeds the allowance
- **THEN** persistence returns an error without replacing the prior committed state

### Requirement: Announcement preference writes follow local change order
A running pager AppView SHALL have at most one announcement preference write in flight. Changes during that write SHALL be coalesced into the latest hidden-ID state, submitted after the earlier write completes. Completion failure SHALL not prevent an already pending newer state from being submitted.

#### Scenario: Hide and show while a write is pending
- **WHEN** hidden IDs change repeatedly before the in-flight write completes
- **THEN** no overlapping write starts and completion submits only the latest state

#### Scenario: Earlier write fails
- **WHEN** an in-flight write fails with newer changes pending
- **THEN** its error remains reported and the newer state is submitted next

#### Scenario: Update prunes hidden IDs
- **WHEN** an announcement update prunes hidden IDs during another write
- **THEN** the pruned state participates in the same serialized scheduling

### Requirement: Unified log trimming reads a bounded tail
Unified log trimming SHALL read at most MAX_SIZE / 2 bytes (2.5 MiB) from the later of the opened file midpoint and its final MAX_SIZE / 2 bytes. It SHALL retain only bytes after the first newline in that window, preserve the inode, and leave the file unchanged if no newline exists there.

#### Scenario: Oversized log
- **WHEN** a log is much larger than MAX_SIZE and has complete lines in its trailing window
- **THEN** trimming reads no more than MAX_SIZE / 2 bytes and retains recent complete lines within that budget.

#### Scenario: No line boundary
- **WHEN** the admitted trailing window contains no newline
- **THEN** trimming leaves the source unchanged.

### Requirement: Unified writer identity belongs to the opened handle
Unified log writers SHALL capture their initial identity from the opened descriptor rather than a subsequent path lookup. On Unix, maintenance SHALL compare this captured device/inode with the current path identity, allowing recovery when replacement or removal occurs between open and writer construction.

#### Scenario: Replacement during open initialization
- **WHEN** a log path is replaced or removed after its descriptor opens but before writer initialization finishes
- **THEN** the writer tracks the old descriptor identity and the next due maintenance can reopen the live path for visible writes.

### Requirement: Image normalization workers have process-wide admission
The shell image normalization pipeline for each `normalize_one` call SHALL run in one process-wide single-worker blocking closure. That closure SHALL include input base64 decoding, optional endpoint transcoding and its PNG base64 encoding, normalization validation/decoding/re-encoding, and output base64 encoding. Its permit SHALL remain owned by the closure until every stage returns or unwinds, even when its async caller is canceled.

#### Scenario: Normalization stages share admission
- **WHEN** an image requires optional endpoint transcoding and/or compression
- **THEN** input decode, conversion, compute, and output encoding all execute while the same worker permit is held

#### Scenario: Caller canceled during decode
- **WHEN** a normalization closure continues after its async waiter is canceled and another image normalization is requested
- **THEN** the new image waits until every stage in the existing closure finishes before entering its own normalization pipeline.

### Requirement: Session rename participates in lifecycle serialization
Within one agent, session rename SHALL share the per-session lifecycle gate with load and delete from authoritative lookup through title commit. It SHALL preserve the distinction between resident actor mutation and dormant storage mutation without waiting on a loader queued behind its own guard.

#### Scenario: Load or delete competes with rename
- **WHEN** rename owns the session lifecycle guard
- **THEN** same-agent load/delete cannot cross its lookup and title commit boundary

#### Scenario: Loader announced behind rename
- **WHEN** a load is announced but awaits the lifecycle guard held by rename
- **THEN** rename resolves current residency without awaiting that blocked load and can complete

### Requirement: Session cleanup TTL cannot wrap or overflow
Session cleanup SHALL establish safe current deletion eligibility before removing history.

#### Scenario: Oversized configured retention
- **WHEN** configured TTL cannot be represented safely
- **THEN** cleanup reports the invalid policy and does not delete session history

#### Scenario: Cutoff cannot be represented
- **WHEN** subtracting the selected retention would exceed supported date bounds
- **THEN** cleanup fails without panic or deletion

#### Scenario: Default retention
- **WHEN** no cleanup TTL is configured
- **THEN** the existing 30-day policy applies

### Requirement: Session cleanup rechecks activity under writer ownership
Session cleanup SHALL establish safe current deletion eligibility before removing history.

#### Scenario: Activity refreshed after initial scan
- **WHEN** a candidate looked expired during scanning but its same-entity activity was refreshed before cleanup acquired the writer lease
- **THEN** cleanup preserves it using the fresh activity timestamp

#### Scenario: Fresh eligibility cannot be established
- **WHEN** cleanup cannot read and validate current activity under its lease
- **THEN** it does not delete that candidate based on the earlier snapshot

### Requirement: Automatic session cleanup updates search projection
Successful automatic session cleanup SHALL schedule eviction of deleted session identities from the search projection for the same storage root. Preserved or failed candidates SHALL NOT be reported as successfully deleted. Eviction SHALL use the existing asynchronous missing-summary handling without creating an absent index.

#### Scenario: Expired indexed session is removed
- **WHEN** automatic cleanup successfully removes an expired session
- **THEN** its identity is queued for search update and the missing-summary path removes its index document

#### Scenario: Candidate is retained
- **WHEN** a candidate is fresh, explicitly skipped, writer-owned elsewhere or fails cleanup
- **THEN** cleanup does not report it as successfully deleted for eviction

#### Scenario: No search index exists
- **WHEN** a cleanup deletion is processed without an existing index
- **THEN** eviction does not create an index solely to remove that document

### Requirement: Retry contended session search projections
A live search worker SHALL retain and retry a session projection update or eviction that fails specifically because SQLite remains Busy or Locked after its own wait. Retry SHALL use a nonzero delay and the existing per-root coalescing queue. Non-contention failures SHALL NOT be treated as lock contention.

#### Scenario: Lock clears after failed eviction
- **WHEN** an indexed session has been deleted and its queued eviction encounters SQLite lock contention
- **THEN** the worker retains the key and retries after a delay, allowing eviction after lock release without another notification.

#### Scenario: Projection succeeds
- **WHEN** a pending update or eviction succeeds
- **THEN** that pending work is removed rather than repeated indefinitely.

#### Scenario: Permanent error
- **WHEN** an update fails with invalid session data or another non-contention error
- **THEN** the worker reports the failure without entering the contention retry loop.

### Requirement: Search version reads distinguish absence from failure
Search index initialization SHALL treat an absent schema-version row as uninitialized, but SHALL propagate a failed schema-version query or decoding operation before continuing document-schema initialization or version stamping.

#### Scenario: Version cannot be decoded
- **WHEN** an existing schema-version row cannot be decoded as its required SQL text type
- **THEN** opening the index returns the error without restamping that row as the current version.

#### Scenario: Fresh metadata
- **WHEN** the index has no meta table or no version row
- **THEN** initialization establishes the existing meta table and can initialize the index normally.

#### Scenario: Readable version
- **WHEN** the version row is successfully read
- **THEN** the existing current/older/newer/readable-malformed version policy remains in effect.

### Requirement: Search quarantine failure stops recreation
Search-cache recovery SHALL stop before recreation when a required quarantine rename fails. Missing source files SHALL be distinguished from unsuccessful isolation. Recovery diagnostics SHALL distinguish an isolated cache from a successfully recreated cache.

#### Scenario: Isolation fails
- **WHEN** a main database or sidecar cannot be moved into quarantine
- **THEN** that recovery attempt reports the isolation failure and does not call recreate at the live path.

#### Scenario: Recreation fails after isolation
- **WHEN** quarantine changes the cache namespace but recreation fails
- **THEN** recovery preserves quarantine artifacts, exposes the namespace change to existing invalidation, and does not report successful empty-cache recreation.

#### Scenario: Isolation completes
- **WHEN** required files are successfully isolated or confirmed absent
- **THEN** recovery may attempt recreation through the existing path.

#### Scenario: Caller observes failed recovery
- **WHEN** isolation or recreation fails
- **THEN** the index caller returns its triggering error instead of unconditionally reopening the live path after failed healing.

### Requirement: Search bootstrap bounds live Timeline readers
Search bootstrap SHALL acquire its configured concurrency capacity before opening each Timeline reader. Capacity SHALL remain held until both the admitted indexing task and any detached blocking Timeline read finish. Identity-checked snapshot readers SHALL continue to be used.

#### Scenario: Session count exceeds descriptor budget
- **WHEN** many sessions are bootstrapped with sufficient descriptors for the configured concurrent work but fewer descriptors than sessions
- **THEN** bootstrap processes their ledgers without retaining one open reader per session.

#### Scenario: Blocking read outlives timeout
- **WHEN** an admitted blocking Timeline read continues after its async timeout
- **THEN** its concurrency capacity remains occupied until the blocking read finishes.

#### Scenario: Reader admission fails
- **WHEN** the storage authority rejects opening a reader
- **THEN** bootstrap reports failure without publishing a completed-bootstrap marker.

#### Scenario: Read-only bootstrap visits many session directories
- **WHEN** Timeline readers are created for search projection
- **THEN** their transient directory capabilities are not retained in the adapter writer cache after reader construction.

#### Scenario: Bootstrap enumerates summaries
- **WHEN** bootstrap lists session summaries
- **THEN** enumeration retains summary values rather than a directory capability per result, without populating the writer cache or weakening identity validation.

### Requirement: TTL cleanup bounds candidate handle ownership
TTL cleanup SHALL discover summaries without retaining a directory handle per result and SHALL process candidates with operation-scoped handle and maintenance lease ownership. Discovery SHALL complete before any deletion. A discovery snapshot SHALL NOT authorize deletion without current same-entity eligibility checks.

#### Scenario: History exceeds descriptor capacity
- **WHEN** the number of sessions exceeds the process descriptor limit but sequential cleanup has sufficient capacity
- **THEN** cleanup can process all eligible candidates without retaining one handle per discovered session.

#### Scenario: Candidate is preserved or rejected
- **WHEN** current candidate state is fresh, hidden, writer-owned, invalid or cannot be opened
- **THEN** cleanup preserves it, emits no deletion callback and releases operation-owned resources.

#### Scenario: Discovery rejects duplicate identity
- **WHEN** the complete discovery scan detects duplicate canonical session identities
- **THEN** cleanup fails before deleting any candidate.

### Requirement: Session scans propagate operational failures
Session discovery SHALL distinguish confirmed missing or invalid entries from operational failures. NotFound and InvalidData candidate errors MAY be skipped; other directory-open, summary-read or physical-identity-read errors SHALL fail the scan rather than return a successful partial result.

#### Scenario: Candidate cannot be inspected
- **WHEN** a candidate directory, summary or required CWD marker cannot be read due to permission or another operational failure
- **THEN** discovery returns the error and cleanup does not start deleting from a partial candidate set.

#### Scenario: Invalid or vanished candidate
- **WHEN** a candidate is confirmed missing or invalid
- **THEN** discovery retains the existing skip behavior while processing other valid entries.

#### Scenario: Search discovery fails
- **WHEN** search bootstrap receives a discovery error
- **THEN** that attempt does not proceed to orphan pruning or completed-bootstrap publication using partial results.

### Requirement: Rewind operations reject historical load failure
Full-history rewind queries and mutations SHALL return a failed historical load rather than operate on an incomplete in-memory projection. The source and live points SHALL remain available for retry. Shell rewind and pending rewind recovery SHALL propagate this failure before applying their dependent effects.

#### Scenario: Historical read fails
- **WHEN** the deferred rewind source fails to read
- **THEN** full-history queries and mutations report failure without consuming the source or changing live points.

#### Scenario: Source becomes readable
- **WHEN** the same pinned source is repaired after a failed load
- **THEN** a subsequent load merges its historical points with live points using existing live-point precedence.

#### Scenario: Cancel requests an internal rewind
- **WHEN** cancellation needs to rewind its conversation but full rewind history cannot load
- **THEN** that internal rewind reports failure before committing its conversation rewind or truncating checkpoints; already committed cancellation terminal facts are retained.

### Requirement: Pinned rewind parsing rejects malformed records
Pinned rewind JSONL readers SHALL reject a nonblank record that fails deserialization, returning InvalidData with its one-based physical line number rather than a successful partial record set. Historical load failure SHALL retain the source and live points for retry. Metadata scans SHALL validate nested snapshot types without retaining file content and SHALL report a parse failure to the picker.

#### Scenario: Invalid record among valid records
- **WHEN** a pinned history contains valid records surrounding an invalid record
- **THEN** the reader fails at that record and no valid prefix is merged into the tracker.

#### Scenario: Retry after repair
- **WHEN** that pinned file is repaired
- **THEN** the next full load succeeds and retains existing live-point precedence.

#### Scenario: Non-record whitespace
- **WHEN** a pinned history is empty or includes blank lines and otherwise valid records
- **THEN** blank lines remain accepted and count toward diagnostic line numbers.

#### Scenario: Metadata parse failure
- **WHEN** the pinned metadata reader encounters a record it cannot deserialize, including a malformed nested snapshot
- **THEN** the picker request reports failure without consuming the historical source or presenting in-memory points as a complete checkpoint list.

### Requirement: Rewind reads belong to the requesting interaction
The client SHALL apply points and preview results only to their current requesting interaction, session and phase. Dismissal SHALL invalidate the pending read. Starting a new read SHALL supersede the previous read. Execution results SHALL follow the separate session-binding reconciliation requirement.

#### Scenario: Dismissed read completes
- **WHEN** points or preview completes or fails after its interaction was dismissed
- **THEN** it does not reopen an overlay, alter the draft or show a failure toast.

#### Scenario: New interaction supersedes a read
- **WHEN** a new read starts before a previous result arrives
- **THEN** the previous success or failure does not alter the new interaction.

#### Scenario: Session ownership
- **WHEN** a result belongs to a session no longer attached to that agent
- **THEN** the result is ignored.

#### Scenario: Another view is active
- **WHEN** the owning agent and session still await the read while another view is active
- **THEN** the result updates its owning agent normally.

#### Scenario: Current points read fails
- **WHEN** the current points request fails
- **THEN** the interaction closes, restores its stashed draft and reports the failure.

#### Scenario: Session ID is reused after unbinding
- **WHEN** a read was issued before unbinding and the same session ID is subsequently rebound
- **THEN** its result is ignored because it belongs to an earlier binding lifetime.

#### Scenario: Same binding is reiterated
- **WHEN** the current session ID is bound again without an intervening unbind or identity change
- **THEN** a pending matching read remains valid.

### Requirement: Trace export does not require valid model configuration
CLI trace dispatch SHALL proceed to session trace validation without requiring successful model configuration loading or AgentConfig construction. Existing session and output errors SHALL remain observable.

#### Scenario: Invalid model config and missing trace target
- **WHEN** model configuration TOML is malformed and trace requests a missing session
- **THEN** the command reports the missing session rather than aborting on model configuration parsing.

### Requirement: Permission persistence uses the shared setting path
Pager SHALL retain PersistSetting for default permission preferences and NotifySessionPermissionMode for current-session changes, without the retired PersistPermissionMode policy and best-effort result variants.

#### Scenario: Default preference write fails
- **WHEN** default permission persistence fails
- **THEN** the shared setting coordinator applies its existing failure/rollback behavior.

### Requirement: Restore feedback does not require an unused degree cache
Pager SHALL present code-restoration summaries and failures without storing restore_degree in AgentSession or forwarding it through internal completion actions. Shared RestoreDegree wire types, parsing and validation SHALL remain intact.

#### Scenario: Loaded or forked restoration result
- **WHEN** session loading or worktree forking completes with a code-restoration summary
- **THEN** Pager displays the existing success or failure feedback and performs the existing follow-up actions without caching restore degree.

### Requirement: Terminal client excludes the entertainment game
Pager SHALL NOT register or run the GBOOM game, its renderer, game simulation clock or exclusive keyboard enhancement layer. Shared image viewing, terminal keyboard restoration, animation clocks, focus handling and debug diagnostics SHALL remain available.

#### Scenario: Command registry without game
- **WHEN** Pager builds its built-in command registry
- **THEN** no gboom command is registered and supported debug commands remain registered.

#### Scenario: Input and terminal operation after game removal
- **WHEN** a user views an image, changes focus or closes the terminal UI
- **THEN** existing image controls and common terminal/input lifecycle behavior remain intact without game-owned state or clocks.

### Requirement: Image numbering does not emit unused dedicated metadata
ACP image construction SHALL omit the unused grow.dev/imageDisplayNumber metadata key. Visible image numbers and textual image anchors, image bytes, URIs, durable identities and generic ACP metadata preservation SHALL remain unchanged.

#### Scenario: Recovered image retains its visible identity
- **WHEN** a numbered image anchor accompanies an explicit attachment submitted or restored by the client
- **THEN** the textual anchor preserves its number and the attachment preserves its content and URI without emitting dedicated display-number metadata.

#### Scenario: Other metadata survives normalization
- **WHEN** an ACP image with unrelated metadata is normalized or admitted
- **THEN** generic metadata remains preserved by the existing normalization and admission paths.

### Requirement: Scroll diagnostics use the debug command entry
Pager SHALL expose the existing scroll HUD toggle through /debug scroll and SHALL NOT register the redundant /scroll-debug alias. The HUD, environment enablement, FPS and scroll logging SHALL remain available.

#### Scenario: Toggle scroll diagnostics
- **WHEN** the user executes /debug scroll
- **THEN** Pager dispatches the existing ToggleScrollDebugHud action and HUD hints reference /debug scroll.

### Requirement: Announcement metadata omits inactive persistence flag
Announcements SHALL NOT expose the unused persistent field. Dismissibility, expiry and hidden-announcement persistence SHALL retain their existing behavior.

#### Scenario: Default announcement payload
- **WHEN** default announcements are serialized for clients
- **THEN** no persistent field is emitted and supported announcement display controls remain present.

### Requirement: Discoverable historical conversation search
Pager SHALL expose `/history [query]` through the existing session picker and session content index, including assistant results and content snippets. `/history --prompts` SHALL retain prompt recall and composer insertion. No separate conversation index SHALL be introduced.

#### Scenario: Search historical answer
- **WHEN** the user runs `/history deployment error`
- **THEN** the session picker opens with that query and requests content results immediately, showing matching snippets through the existing picker and allowing the selected session to be resumed.

#### Scenario: Browse before searching
- **WHEN** the user runs `/history` without a query
- **THEN** the picker opens with recent sessions and focused search input; editing the query uses the existing debounced content search.

#### Scenario: Recall a prompt
- **WHEN** the user runs `/history --prompts`
- **THEN** the existing prompt-history overlay opens and accepting a match inserts its text into the composer.

### Requirement: Conversation search failures and stale completions
Pager SHALL show a diagnostic for the current content search when the index is disabled, the request fails or times out. A failed search SHALL NOT be represented solely as an empty successful result. Completions from a closed picker or superseded query SHALL NOT mutate results or show diagnostics in the current picker.

#### Scenario: Index disabled
- **WHEN** the current content search returns the index-disabled diagnostic
- **THEN** loading ends and the user sees the diagnostic while the picker remains usable.

#### Scenario: Old search completes after reopen
- **WHEN** a picker is closed and reopened before an older request finishes
- **THEN** the old results and errors are ignored even if the reopened picker has the same query.

### Requirement: Interjection display preserves user text across resume
运行中用户输入 SHALL 将用户可见文本与模型专用插话指令分开持久化。显式技能正文 SHALL 来自关联的独立加载结果，不再追加到用户输入或其插话信封。恢复 SHALL 展示保存的用户文本；用户自己写入的标记 SHALL 保留，显示文本 SHALL NOT 通过解析模型提示标签恢复。

The live transcript SHALL render a durable steer only after its input consumption is acknowledged, using the same message identity as history replay. Enqueue or admission MAY show transient feedback. When the target closes before consumption, an admitted steer SHALL retain its input identity through the existing FIFO fallback and appear in the transcript at its eventual delivery boundary. These rules SHALL apply to both a shared queue promotion and a local queued item sent through direct steering. On cancellation, Pager SHALL consider only the cancelled foreground prompt for a pristine rewind. A stashed submission for another input SHALL remain under its existing admission and delivery owner.

#### Scenario: Foreground is cancelled before pending steering is consumed
- **WHEN** the user promotes queued input into a running Turn while a tool blocks its steering boundary, then cancels the Turn before the input is consumed
- **THEN** the live transcript shows no committed steer for the cancelled target and shows the input once when its original identity is consumed after rerouting. Pager does not restore the admitted steer to the composer as a draft.

#### Scenario: Steering is consumed in the original Turn
- **WHEN** a pending steer reaches its safe boundary and Shell durably consumes it
- **THEN** all attached panes can render one committed message using the persisted display identity, and delivery of its matching history echo cannot add another row.

#### Scenario: Resume after accepted steering
- **WHEN** 运行中输入在加载前提满足后被消费，显示更新随后被回放
- **THEN** 显示清理后的原始输入，模型上下文保留适用的插话指令与独立技能结果，不把 Runtime 信封显示为用户文字。

#### Scenario: Direct interjection injection
- **WHEN** 没有队列输入身份的直接插话被接纳
- **THEN** 同样保留显示与模型内容的分离以及图片块；含技能引用时，先建立 Runtime 持有的稳定关联身份，再执行相同加载前提。

#### Scenario: User authors prompt-like markup
- **WHEN** 用户输入包含字面的 user_query 标签
- **THEN** 标签作为用户文字保留，不被当作 Runtime 包装解析或删除。

证据入口：`crates/codegen/shell/src/session/actor/interjection.rs` 的直接注入与 consume_steer_inputs、`crates/codegen/pager/src/acp/tracker.rs` 的持久显示文本回放。

### Requirement: Paste collection preserves input-batch boundaries
A detected unbracketed multiline paste SHALL remain one pending insertion across bounded input collection passes. Reaching an event budget SHALL yield without committing the paste prefix. The existing idle boundary SHALL flush the complete insertion even without a subsequent input event. A completed bracketed `Event::Paste` SHALL retain its own boundary and SHALL NOT absorb or discard later events merely because they were collected in the same input batch.

#### Scenario: Large paste exceeds collection budget
- **WHEN** one continuous multiline paste exceeds the input extension event budget and ends with an unterminated line
- **THEN** its complete text is inserted once as one paste, without separately routed tail keystrokes or multiple chips.

#### Scenario: Exactly exhausted batch becomes idle
- **WHEN** collection reaches its event budget and no further input arrives
- **THEN** the idle deadline flushes the pending paste without requiring another key.

#### Scenario: Event-loop fairness
- **WHEN** a large paste is still arriving
- **THEN** each collection pass retains its bounded event budget and returns to the main loop.

#### Scenario: Ordinary input remains ordinary
- **WHEN** input is a normal key, a completed bracketed paste, or a non-paste event storm
- **THEN** existing key routing and bounded handling remain unchanged.

#### Scenario: Control key interrupts pending collection
- **WHEN** a control key arrives during detection or at the next pending-paste batch
- **THEN** collection returns without waiting for the remaining paste tail and retains the control key for normal routing.

#### Scenario: Bracketed paste followed by ordinary input
- **WHEN** one input batch contains a completed bracketed paste followed by Enter, text, navigation or a control key
- **THEN** Pager routes the paste and each subsequent key separately in arrival order without adding the keys to paste text or dropping them.

#### Scenario: Bracketed paste followed by a multiline-shaped key run
- **WHEN** one input batch contains a completed bracketed paste followed by character, Enter and another character keys
- **THEN** Pager retains three ordinary key events after the Paste rather than synthesizing another Paste.

#### Scenario: Two completed bracketed pastes
- **WHEN** one input batch contains two completed `Event::Paste` values
- **THEN** Pager preserves two paste events in their original order rather than combining their content.

### Requirement: Usage exposes provider-model totals and cache-hit rates
`/usage` SHALL display total token consumption and provider/model breakdowns using full input plus output including cache-hit input. It SHALL show known cached input, cache-field availability, cache-hit percentages for measured input and input-token coverage overall and per provider/model, within the labeled ledger reporting window. Rates SHALL include only attempts with valid known cache read and full input; missing cache fields SHALL NOT become zero-hit samples. The identity SHALL be captured from the selected catalog route before sampling, not from provider-returned model aliases.

#### Scenario: Switch provider or model
- **WHEN** calls use different provider/model identities, including providers serving the same wire model name
- **THEN** prior charges remain in their original groups and overall usage is their cumulative sum.

#### Scenario: Weighted total rate
- **WHEN** models have different input volumes and cache hits
- **THEN** overall measured rate is known cache-hit input divided by full input of the same read-known attempts, rather than the arithmetic mean of model percentages; coverage is that measured input divided by all recorded known full input. Each model shows its own totals, available cached input, measured rate and coverage.

#### Scenario: Single model and empty input
- **WHEN** only one model has usage or an entry has zero input
- **THEN** the model identity is still shown and a zero denominator displays N/A rather than a fabricated percentage.

#### Scenario: Incomplete or invalid usage
- **WHEN** the ledger is incomplete or cached input exceeds reported total input
- **THEN** incomplete rates and coverage are identified as based on recorded usage and invalid ratios display N/A; no misleading exact overall percentage is asserted. Missing cache details alone do not mark independently known total token consumption as incomplete.

#### Scenario: Existing display paths
- **WHEN** usage is opened in fullscreen, inline or minimal mode
- **THEN** the same statistics projection is shown, and `/session-info` remains unchanged.

#### Scenario: Mixed reported and unreported cache reads
- **WHEN** A 报告 full input=100、read=80，B 报告 full input=900 且 read 缺失
- **THEN** 总输入为 1,000，详情显示已知样本命中率 80% 与已记录输入覆盖率 10%，缓存累计标为已知部分；B 若明确 read=0，则命中率为 8%、覆盖率为 100%。

#### Scenario: Cache writes and unknown reads
- **WHEN** read 已知而 write 缺失，或所有 read 都未知
- **THEN** 前者仍按已知 read 计算命中率并标记 write 未知，后者命中率显示 N/A；write 从不进入命中分子。

### Requirement: Goal tool success closes its running UI row
CreateGoal、GetGoal 与 UpdateGoal 成功结果 SHALL 投影为带原工具调用 id 和结构化输出的 ACP Completed 更新，使客户端在当前 turn 内停止对应工具行的运行状态与计时。

#### Scenario: Read or create completes while the turn continues
- **WHEN** Goal 查询或创建成功，模型随后继续推理或执行其他工具
- **THEN** 对应 Goal 工具行立即完成，不把后续工作耗时记为该工具的读取或创建耗时。

#### Scenario: Goal update or failure
- **WHEN** Goal 状态更新成功或工具返回错误
- **THEN** 既有成功 Completed 和错误 Failed 语义保持不变，不把错误伪装成成功。

证据入口：`crates/codegen/shell/src/session/acp_conversion.rs::acp_tool_update`、`crates/codegen/pager/src/acp/tracker.rs`。

### Requirement: Detailed token counts use comma grouping
Usage 与 Goal 详情中的完整 token 数字 SHALL 使用每三位逗号分隔，并保留不完整账本的 ≥ 标记；预算及未分类历史 SHALL 使用相同格式。紧凑状态栏可以保留 k/M 单位。

#### Scenario: Large incomplete Goal usage
- **WHEN** Goal 详情包含累计、缓存命中、缓存未命中、输出、预算或未分类历史的大数
- **THEN** 例如 100000000 显示为 100,000,000，≥ 和分类含义不变。

### Requirement: Ordinary agent status shows session usage

没有 Goal 的普通主会话 Agent 视图 SHALL 在原 Goal 插槽显示本 session 跨 resume 的 lifetime 已记录累计 token 与可测量的输入缓存命中率，并在点击时打开 Usage 页。数据 SHALL 来自可恢复 session ledger 的变化投影，不使用定时轮询、context 窗口压力或 prompt 总额累加替代账本。子 Agent 内嵌视图不增加一个指向父会话用量的入口。

总消费完整性与缓存率可计算性 SHALL 独立表达：总消费不完整时累计保留 `≥`；缓存率按 cache read 与 full input 均已知的同一批样本计算，未知 attempt 不进入分子或分母。只要样本输入大于零且 `0 ≤ cached input ≤ measured input ≤ recorded input`，状态栏 SHALL 显示该比例。总消费不完整或 cache read 覆盖不完整时，比例前 SHALL 标注 `measured cache`，不将样本比例表述为全部实际消费的精确比例。只有无有效分母或计数无效时才显示缓存率 N/A；尚无用量快照时保持未知占位。

#### Scenario: Calls and late child settlement

- **WHEN** 普通会话产生主调用、已归属的子任务消费或不完整标记
- **THEN** 状态栏按账本 lifetime 已记录 input + output（含 cache hit）更新；重复累计快照不重复加账。完整总量与完整缓存明细显示普通缓存率；部分测量样本显示 `measured cache` 比例，详情页展示同一口径的比例与已记录输入覆盖率。

#### Scenario: Empty or incomplete usage

- **WHEN** 账本没有可测量输入、cached input 超过 measured input，或 measured input 超过 recorded input
- **THEN** 缓存率显示 N/A；总消费不完整仍独立显示 `≥`。仅缓存明细缺失不会使精确总量显示下界。

#### Scenario: Steering interrupts an attempt without final usage

- **WHEN** 会话已有可信输入与缓存数据，用户补充输入使一个已开始的请求以未知用量结算
- **THEN** 状态栏保留此前样本的缓存率并显示 `measured cache`，总量标为下界；此未知请求不作为零命中样本，不清空已有计数，也不使有效比例变成 N/A。

#### Scenario: Known samples continue after repeated interruptions

- **WHEN** 会话先记录 input=100、cache read=80，随后有一次或多次未知用量打断，再记录 input=900、cache read=810
- **THEN** 缓存率按 890/1,000 显示 `measured cache 89.00%`；总量仍标下界，不能沿用首次比例、平均请求百分比或因后续成功清除未知消费事实。

#### Scenario: Partially reported cache reads

- **WHEN** 所有总消费已知，其中 A 的 input=100、read=80，B 的 input=900、read 未报告
- **THEN** 总输入为精确的 1,000，状态栏显示 `measured cache 80.00%`；Usage 详情显示已记录输入覆盖率 10.00%。若 B 明确报告 read=0，则显示完整缓存率 8.00% 与覆盖率 100.00%。

#### Scenario: Explicit zero reads and missing writes

- **WHEN** 有正数输入，所有 cache read 明确为零，但 cache write 未报告
- **THEN** 缓存率为 0.00%，cache write 缺失不使缓存率 N/A；只有总消费或 cache read 覆盖不完整才要求 measured 限定。

#### Scenario: No measured sample yet

- **WHEN** 会话只有未知消费，或所有已记录输入都没有可信 cache read
- **THEN** 缓存率为 N/A；首个有效样本随后到达时自动显示带适用限定的比例，不要求新建会话或手动重置。

#### Scenario: Narrow status preserves the scope qualifier

- **WHEN** 窄屏裁剪包含 measured 缓存率的用量区域
- **THEN** 不能留下完整可读的百分比却裁掉其 measured 限定；允许隐藏或截短该项，点击区域保持在可见范围内。

#### Scenario: Open usage or Goal details

- **WHEN** 用户点击普通会话用量或已有 Goal 的状态区域
- **THEN** 普通用量打开既有 Usage 面板的 Usage 页，Goal 继续打开 Goal 详情；窄屏下点击区域不能超出可见区域。

#### Scenario: Resume or reconnect

- **WHEN** 客户端重新连接存活进程或在新 actor incarnation 从持久 Timeline 恢复被打断过的会话
- **THEN** normal 状态栏按此前与当前 incarnation 的 lifetime 计数显示同一测量比例及 incomplete 限定，不重置为零或只显示 resume 后新增用量；resident reconnect 不重复累计。

#### Scenario: Usage details across resumes

- **WHEN** session 至少经历一次有新增模型消费的冷 resume
- **THEN** Usage 页顶部显示 lifetime 总计，并按 Initial run、Resume #1… 展示各 incarnation 的新增消费；各段之和与 lifetime 已知总量及缓存覆盖计数一致。

证据入口：`crates/codegen/pager/src/views/agent_status.rs::session_usage_status_line`、`crates/codegen/pager/src/app/status_blocks.rs::session_usage_block_text`、`crates/codegen/pager/src/app/acp_handler/tests/mod.rs::transient_session_usage_replaces_totals_without_context_or_scrollback`、`crates/codegen/chat-state/src/actor/state.rs`。新展示场景待本 change 实施验证。

### Requirement: Sampling previews are isolated by attempt and delivery capability

采样输出 SHALL 显式声明最终结果交付、可废弃 attempt 预览或不可撤销流的交付能力。可废弃预览 SHALL 在 text、reasoning、工具参数、signature、合并缓冲及终态上保留请求与 attempt 归属，废弃旧 attempt 后才能显示下一 attempt 的内容。不可撤销的响应帧一经外发 SHALL 阻止透明重新采样。多个消费者 SHALL 按实际交付边界采用最严格限制；对可废弃候选，不支持撤回的附加观察者 SHALL 先缓冲到接纳后交付，从而不暴露被废弃的预览。发起不可撤销标准流的客户端 SHALL 保持实时输出及输出后停止恢复的约束。

#### Scenario: Retry after preview output
- **WHEN** 支持 attempt 废弃的 Pager 已展示部分文本和工具参数，随后允许恢复
- **THEN** 旧 attempt 的预览被标为废弃或移除，合并缓冲先处理废弃屏障，新 attempt 独立累积且旧迟到 delta 不污染它。

#### Scenario: Irreversible headless output
- **WHEN** Minimal 的原生终端滚动区、标准 headless 或外部客户端已经收到无法撤销的响应帧
- **THEN** 后续失败终止当前输出，不把新生成内容拼成同一成功响应；只收最终结果模式可依其能力恢复。

#### Scenario: Consumer capability becomes stricter
- **WHEN** 同一请求存在多个消费者或中途接入不支持撤销的消费者
- **THEN** 不假定所有已发布输出可撤销；可废弃候选的未知观察者只在 Accepted 后收到缓冲内容，Discarded 后零候选内容外发，已接纳历史的 load 不重复补发该候选。

#### Scenario: Durable admission is not acknowledged
- **WHEN** 候选流完成但会话接纳尚未确认
- **THEN** 客户端仍将其视为未接纳候选，不发布 Accepted 或可执行工具结果。

#### Scenario: Recovery is denied
- **WHEN** 请求因输出不可撤销、用量不完整、额度耗尽、owner 失效或协议冲突而停止
- **THEN** 终止诊断在既有 attempt evidence 中保留对应停止条件及累计 attempt 数，常规自动恢复保持正常运行活动而不额外弹出警告。

#### Scenario: Reconnect misses the candidate terminal boundary
- **WHEN** Pager 断线期间错过候选的 Accepted 或 Discarded，主会话或复用的子任务视图仍持有未确认预览
- **THEN** 重连丢弃未重新确认的旧预览，只以已接纳内容展示成功历史，不因较新的独立事件 cursor 保留废弃预览；加载失败保留候选归属，再次重连也不能把未确认候选变成已接纳历史。

#### Scenario: Interaction or replay overlaps a sampling candidate
- **WHEN** 候选仍待接纳时到达文件/终端等驱动客户端请求、权限请求或定向历史回放
- **THEN** 原交互与定向路由继续生效，不把请求缓冲到接纳之后或广播给附加观察者；普通交织通知与候选在最终交付时保持原 eventId 顺序。

### Requirement: Generic tool failures render their terminal content once

Pager SHALL assign the terminal content of a generic successful tool call to its output presentation and the terminal content of a generic failed tool call to its error presentation. It SHALL NOT place the same failed content in both fields or render it twice.

#### Scenario: Failed generic tool has diagnostic content
- **WHEN** a generic tool call completes as Failed with nonempty text content
- **THEN** the expanded row shows that text once as the error and has no duplicate output copy.

#### Scenario: Successful generic tool has output
- **WHEN** a generic tool call completes successfully with nonempty text content
- **THEN** the expanded row retains the text as output without manufacturing an error.

### Requirement: Session usage retains agent attribution behind aggregate surfaces

会话用量账本 SHALL 将本会话主 Agent 与每个已结算子 Agent 的已知 token 消费分别归属，同时 SHALL 使总体等于这些消费的累计结果。当前 `/usage`、headless usage 与没有 Goal 的 normal 状态栏 SHALL 只展示既有总体及 provider/model 投影，不公开 Agent 分项。

#### Scenario: Main and child agents consume tokens
- **WHEN** 主 Agent 产生模型消费，两个具有不同 `subagent_id` 的子 Agent 完成并回传各自累计消费
- **THEN** 会话总体包含三者消费各一次，Agent 分项能分别识别主 Agent 与两个子 Agent，并保留每项已知 token 数。

#### Scenario: One child uses multiple models
- **WHEN** 同一子 Agent 的终态累计快照包含多个 provider/model 分项
- **THEN** provider/model 分项继续按模型累计，该子 Agent 分项累计这些模型消费，且会话总体不遗漏或重复任何一项。

#### Scenario: Existing aggregate displays
- **WHEN** 包含子 Agent 消费的会话账本投影到 `/usage`、headless usage 或 normal 状态栏
- **THEN** 当前界面和公共 usage 形状显示包含子 Agent 的总体及缓存字段可用性/覆盖信息，但不增加 Agent 分项字段或逐 Agent UI。

#### Scenario: Incomplete child settlement
- **WHEN** 子 Agent 回传已知下界并标记用量不完整，或其用量无法可靠应用
- **THEN** 已知消费仍按原 `subagent_id` 归属，既有 incomplete 规则继续阻止总体被表示成精确完整值。

证据入口：`crates/codegen/chat-state/src/usage.rs`、`crates/codegen/shell/src/session/actor/updates.rs`、`crates/codegen/shell/src/extensions/notification.rs`、`crates/codegen/pager/src/app/status_blocks.rs`。

### Requirement: Cancelling turns reconcile against authoritative prompt state

Pager SHALL 在发送取消后用短时、单请求在途且有总期限的状态核对覆盖 `TurnCancelling`。只有匹配目标的持久 terminal 才确认任务结束。Unknown、不可达或超时 SHALL 结束界面上的阻塞等待并展示取消未确认，保留目标身份和取消意图；用户可编辑草稿及继续核对，但不得据此推进下一条执行或发布取消成功。时间本身 SHALL NOT 伪造成功终态。

#### Scenario: Cancel targets a vanished session
- **WHEN** Pager 已进入 `TurnCancelling`，但 shell 不再拥有运行 handle，因而不会发送取消终态
- **THEN** Pager 在短窗口后核对 runtime 与持久状态；没有 terminal 证据时显示取消未确认并允许编辑输入，不把 handle 缺失当作 session 消失或自动派发队列。

#### Scenario: Cancel is still being processed
- **WHEN** 权威查询仍返回 running 或 settling
- **THEN** Pager 保留取消意图，显示相应阶段，安排下一次有界核对，且同一目标同时最多一个实际查询在途。

#### Scenario: Cancel terminal notification was missed
- **WHEN** 权威查询返回同一 session、prompt 与实例对应的 terminal 状态
- **THEN** Pager 通过既有 single-finalizer 路径结束原 turn，不重复添加终态或重复推进队列。

#### Scenario: Cancel status query times out
- **WHEN** 状态查询在期限内没有完成
- **THEN** Pager 显示取消尚未确认并保持可交互，不宣称底层执行或写入已停止，也不因本次超时启动替代执行。

证据入口：`crates/codegen/pager/src/app/root/dispatch/turn.rs`、`task_result.rs` 及其 tests。本 change 收紧既有 unknown/error 退出 cancelling 的含义。

### Requirement: Failed initial session load returns to its origin

Pager SHALL 把首次 resume 创建的 Agent 视为加载期临时实体。加载失败时 SHALL 删除该临时实体，恢复发起前的 Welcome、Agent 或 Dashboard，并显示可操作的失败信息；不得留下没有 session identity 的可见输入页。

#### Scenario: Resume from welcome fails
- **WHEN** Welcome 中选择的 session 加载失败
- **THEN** 临时 Agent 被删除，界面回到 Welcome，用户可以再次选择并重试。

#### Scenario: Resume from an existing agent or dashboard fails
- **WHEN** 用户从既有 Agent 或 Dashboard 发起 resume 且加载失败
- **THEN** 界面恢复到该发起 surface，既有 Agent 状态不被临时失败页替换。

#### Scenario: In-place reload fails
- **WHEN** 失败结果属于已有 Agent 的原地 reconnect/reload window，而不是首次加载临时 Agent
- **THEN** 继续由既有 reload-window 回滚语义处理，不删除真实 Agent。

证据入口：`crates/codegen/pager/src/app/root/dispatch/session/load.rs` 与 `tests/session/load.rs`。

### Requirement: Context info results are bound to their requesting session view
The client SHALL apply an asynchronous context-info result only when its
session identity and session-binding epoch still match the requesting
AgentView; the check SHALL happen before updating live context state or any
scrollback/modal projection. A zero nonce SHALL retain scrollback intent, and
a nonzero nonce SHALL additionally match the open usage modal epoch as part of
that same pre-mutation validity check.

#### Scenario: Late result after rebinding is ignored
- **WHEN** a context-info request completes after the AgentView is rebound or unbound and rebound
- **THEN** neither live context state nor scrollback or modal state is changed

#### Scenario: Current success and failure retain their surface routing
- **WHEN** a result matches the session identity and binding epoch, and any nonzero nonce matches the open usage modal
- **THEN** success updates live context before routing to zero-nonce scrollback or matching modal, while failure routes only to that same surface

#### Scenario: Same-session reopen rejects the old modal result
- **WHEN** a nonzero-nonce context-info request completes after the usage modal is closed and reopened for the same session with a new modal nonce, even if the session binding is unchanged
- **THEN** neither live context state nor the reopened modal or scrollback state is changed

### Requirement: Agent communication tools expose their intent and result

通信工具 SHALL 在同一发送工具行显示实际工具身份、参与方、简短状态和有界正文。固定 UI 文案 SHALL 使用英文，消息正文 SHALL 保持原语言。常规列表、展开与正文详情 SHALL NOT 增加 Sideband、主上下文去向或投递模式的解释行；完整身份、原始参数和回执数据 SHALL 在按需详情中可检查。状态 SHALL 来自结构化事实，不通过错误文案猜测投递结果。

#### Scenario: Parent sends queued guidance
- **WHEN** agent 发送消息并收到 durable receipt
- **THEN** 原工具行由 Sending 更新为 Received，显示目标和正文；不另加 ACK 行，不显示已读、已生效或任务完成，也不追加投递机制解释。

#### Scenario: Immediate guidance and uncertain acknowledgement
- **WHEN** 父消息请求安全中断，或已派发的消息因超时、断连或取消无法确认接收
- **THEN** 安全中断参数在按需数据中保留且不推断不可中断工具已停止；无法确认时原行显示 Unconfirmed 和简短原因，不将其当作未送达，不自动重发。

#### Scenario: Parent child or peer inquiry
- **WHEN** ask 得到 Sideband 答案
- **THEN** 原行显示 Answered、问题摘要和答案摘要，接收侧身份准确，完整问答可展开。

#### Scenario: Inquiry state lookup
- **WHEN** get_inquiry 成功查询到失败的 inquiry
- **THEN** 查询成功与 inquiry 失败分别表达，不将两者状态合并。

### Requirement: Parent message receipt appears in its child view

子 agent SHALL 在父消息持久接收后显示一条有稳定 receipt 身份的接收记录，保留来源和原文。常规 UI SHALL 使用英文简洁标题，不强制展示投递模式；原始参数可在按需数据中查看。接收记录 SHALL NOT 冒充人类输入、接收方主动发送工具或额外模型消费。

#### Scenario: Receipt while the child is busy
- **WHEN** child 持久接收消息但尚未消费
- **THEN** 所属视图显示 Message from parent 及正文，不抢焦点，不声称已经执行。

#### Scenario: Duplicate or replayed receipt
- **WHEN** 同一 receipt 在重试、重连或消费后冷恢复中再次投影
- **THEN** UI 保持一条记录，不重复消费或触发副作用。

#### Scenario: Receipt projection fails after commit
- **WHEN** durable commit 成功但 UI 发布失败
- **THEN** 回执仍有效，恢复从持久事实补显示，不重复发送。

#### Scenario: Normal and minimal history
- **WHEN** 在 normal/minimal 或未选中的子视图接收消息
- **THEN** 记录属于正确 Session，Minimal 只打印一次不可变收件事实，主 turn 完成不终止独立 inquiry 行。

### Requirement: Communication presentation preserves readable text

通信记录 SHALL 默认提供有界正文预览，保留可展开、选择和复制的完整文本。工具、参与方、状态与消息正文 SHALL 能在窄终端中辨认，状态不得仅通过颜色区分。

#### Scenario: Long Unicode message containing an image path
- **WHEN** 消息含中文、多行内容、长任务名或本地图片路径
- **THEN** 预览按终端显示宽度换行和明确截断，展开保留原文，图片引用不会替代整条消息文本。

#### Scenario: Keyboard access to communication details
- **WHEN** 用户只使用键盘选择通信记录并进入现有详情入口
- **THEN** 可以阅读和复制完整消息、方向及结果，无需鼠标操作。

### Requirement: Parked foreground waits preserve live control feedback
Pager 在前台等待工具或子 Agent 而采用 parked 显示时，SHALL 继续显示已接收的实时控制反馈，优先于后台任务静态提示；该显示 SHALL NOT 将真实前台改为 Idle、提前应用模型或新增终态事件。终态清除反馈后 SHALL 恢复原等待提示及适用的任务点击区。

#### Scenario: Model selection during a subagent wait
- **WHEN** 前台等待子 Agent，已有待处理模型切换状态
- **THEN** 状态行显示该模型转换信息，切换仍由 Shell 在 Step 边界提交。

#### Scenario: Tool wait with or without background work
- **WHEN** 前台等待工具输出，并收到控制 Pending 或 Applying 反馈
- **THEN** 无论后台任务数量是否为零，都显示反馈，并在窄终端按可用宽度裁剪。

#### Scenario: Control feedback settles
- **WHEN** 权威终态已清除实时反馈而前台仍 parked
- **THEN** 状态行恢复后台任务或 waiting 提示及原有排队、steer 语义，不重复追加完成行。

### Requirement: Hook projections preserve tool ownership across resume

终端 SHALL 使用稳定工具调用身份关联实时与恢复的 pre_tool_use/post_tool_use Hook，保留完成工具及合并 Edit 的归属；SHALL 按 occurrence 身份去重，不能把 Hook 猜测挂到最后一个工具或覆盖其他 occurrence 的详情。

#### Scenario: 对话先恢复而 Hook 后到达
- **WHEN** 完整工具历史已重放，之后收到历史 pre/post tool Hook
- **THEN** Hook 附着到对应工具行，不在尾部逐项创建工具 Hook 行。

#### Scenario: 并行工具与合并 Edit
- **WHEN** 两个工具完成顺序不同，或同文件 Edit 已合并
- **THEN** 每个 Hook 仍属于包含其调用的行，同 phase 的多个 occurrence 均保留。

#### Scenario: 重复快照
- **WHEN** 相同 occurrence 在实时与多次恢复快照中出现
- **THEN** 同一视图只展示一次该 occurrence。

#### Scenario: 实时 Hook 先于工具行到达
- **WHEN** 实时 pre/post Hook 早于相应 ACP ToolCall 到达
- **THEN** 按工具身份暂存并在工具行到达时附着；若该工具隐藏或回合结束仍无锚点，则保留显式生命周期记录，不错挂其他工具。

证据入口：`crates/codegen/pager/src/acp/tracker.rs`、`crates/codegen/pager/src/app/acp_handler/session_notification.rs`。

### Requirement: Unanchored historical hooks have a compact inspectable presentation

终端 SHALL 显式识别历史 Hook 快照；没有对应 pre/post 展示位置的历史生命周期 Hook、无可靠工具锚点的 Hook 与说明 SHALL 合并到每视图一个默认折叠的历史条目，保留身份、事件及运行结果。历史 stop SHALL 不影响当前 turn 的待挂接 Hook。根与子会话视图 SHALL 使用相同行为。

#### Scenario: 恢复大量生命周期与隐藏工具 Hook
- **WHEN** 恢复包含大量 notification、session、stop 或没有展示工具行的 Hook
- **THEN** 它们集中在一个可展开历史条目，失败与阻止详情仍可检查。

#### Scenario: 加载结束后才收到快照
- **WHEN** loading 已结束且另一个 turn 正在运行，历史快照才到达
- **THEN** 仍按历史处理，不加入当前 stop stash，也不生成逐项实时通知。

#### Scenario: 加载期间收到实时执行
- **WHEN** resident actor 在客户端加载期间产生新的实时工具 Hook
- **THEN** 按实时身份关联或暂存，不因 loading 状态误认成历史快照。

证据入口：`crates/codegen/pager/src/scrollback/blocks/tool/lifecycle.rs`、`crates/codegen/pager/src/app/acp_handler/session_notification.rs`。

### Requirement: Forked response history belongs to the new lineage

普通 fork SHALL 在新 Timeline lineage 中保留已继承的响应展示。父 response projection SHALL 经父 Timeline 核对后转换成继承历史，不能把父 admission identity 作为子 Timeline authority；恢复 SHALL 不重新采样或执行工具。

#### Scenario: Fork inherits projected text and reasoning

- **WHEN** 普通 fork 继承父会话的 admitted text、reasoning 及其后工具历史
- **THEN** fork 的 typed/raw/direct replay 各显示一份有序历史，且不携带父 admission/candidate 身份。

#### Scenario: Fork excludes discarded response history

- **WHEN** 父会话含 rewound、quarantined response 或 fork 指定截断点
- **THEN** 子会话只继承所选历史，不复活被排除的 raw candidate；子 lineage 不携带父展示游标或执行资格。

### Requirement: Resident replay preserves the physical snapshot frontier

Resident reconnect SHALL 以同一会话 owner 捕获的 Timeline 完整前缀与事实截点作为初始历史和 delta 的共同边界，保持 response、工具和独立事件顺序及恰好一次交付；不使用已删除的 updates offset。Cursor SHALL 绑定 session/lineage、projector 版本、事实覆盖及展开位置，不能把较早 display anchor 当作交付进度。原 live gate 和 load 完成屏障保持。

#### Scenario: Response completes between authority and cache snapshots
- **WHEN** 采样在 resident 恢复屏障期间产生 response 或后继工具事实
- **THEN** 原 writer 暂缓其提交，初始历史只消费完整截点；恢复 live gate 后再放行后续提交，屏障期间活动 attempt 的完整正文仍可交付，不丢失被 mute 的片段。

#### Scenario: Already synthesized response reaches the physical cache
- **WHEN** 同一来源事实已在 snapshot 展示，随后出现在 buffered live
- **THEN** 去重该事实并继续交付后继独立更新，不重排或丢失。

### Requirement: Communication bodies support Markdown and lossless source access

通信记录的消息、问题与回答 SHALL 支持正文 Markdown 展示，并与方向、身份、状态和错误等界面字段分开渲染。折叠记录 SHALL 按状态提供以显示宽度计算的有界预览：等待询问最多两行问题，已回答最多一行问题加两行答案，询问失败最多一行问题加两行原因，父消息最多两行消息；投递未知 SHALL 保留原因预览。展开正文和详情 SHALL 保留全文浏览、选择及原始 Markdown 复制入口，原始协议数据 SHALL 可单独查看，默认正文 SHALL NOT 重复附上整份 JSON。查看模式 SHALL NOT 改写存储原文、模型输入或原始工具结果。

#### Scenario: Answer becomes visible without opening details
- **WHEN** 等待中的询问完成并返回答案
- **THEN** 同一默认行保留问题摘要并展示答案摘要；预览直接派生自已有正文，不启动额外模型总结，失败时在同一位置显示实际原因。

#### Scenario: Markdown question and answer
- **WHEN** 询问的问题或回答含标题、列表、引用、行内代码、代码块、链接或表格
- **THEN** 详情将问题与回答分为独立正文区域并使用现有 Markdown 能力展示，原文视图和复制保留 Markdown 源文本及代码缩进。

#### Scenario: Exact source differs from rendered Markdown
- **WHEN** 问题、答案或消息含 tab、CRLF、soft break、围栏或复杂链接语法
- **THEN** 原文复制保留实际接收的正文字符串，不从展开 tab、合并 soft break 或添加元信息的渲染结果重建。

#### Scenario: Parent message and incoming inquiry use the same body behavior
- **WHEN** 同样的 Markdown 出现在父消息接收通知、询问发送行或询问接收行
- **THEN** 三个入口提供一致的正文展示、原文访问和复制行为，图片路径或 Markdown 图片引用不替代整条文字记录。

#### Scenario: Body cannot override communication metadata
- **WHEN** 正文含看似“已接收”“来自父 Agent”的标题，或任务名含 Markdown 控制字符
- **THEN** 界面元信息仍由结构化事实产生并与正文分区，正文不改变真实参与方、交互模式和状态。

#### Scenario: Full source after clipping and resize
- **WHEN** 中文、emoji、长代码行或表格在小宽度下被预览截断并随后调整终端宽度
- **THEN** 正文重新排版，截断有明确标记，全文和复制不丢失；两个不同正文区之间不发生代码围栏或表格结构串扰。

#### Scenario: Replay and minimal rendering
- **WHEN** 通信记录通过 normal、minimal 或重连回放展示
- **THEN** 各入口保持相同语义及原文，Minimal 仍只在询问自身终态后追加接收行，父消息不可变收件通知仍仅追加一次，显示切换不触发新的消费或 Hook。

#### Scenario: Keyboard reading preserves established navigation
- **WHEN** 用户从选中的通信记录进入详情，切换正文/原文/数据并返回
- **THEN** 现有展开、详情、搜索、选择、换行和关闭操作保持可用，输入状态不误触查看动作，Tab 不被改成详情分页；退出恢复原记录的焦点和位置。

#### Scenario: Result arrives during reading
- **WHEN** 新的终态内容到达而用户已滚动离开底部或正在选择正文
- **THEN** 状态更新仍关联原记录，不抢焦点或跳到其他 Session，不以新内容替换正在复制的选区；显示更新后仍可查看最新完整结果。

### Requirement: Accepted response history is rebuilt from Timeline authority

所有 production replay 入口 SHALL 从已校验的 Timeline 事实和选定 branch 派生确定性的 response history；canonical 正文、identity、quarantine 与 anchor 以该事实为准，不保存或对账第二份 response projection。建立 cursor cutoff 或释放 buffered live 前 SHALL 确认同一截点内的历史覆盖与顺序。运行现场就绪后允许普通输入。历史按页读取，较旧页面 SHALL NOT 改变实时交付游标，每页仍按事实顺序投影。

#### Scenario: Process stops after Timeline admission
- **WHEN** durable admission 后、public Accepted 交付前退出
- **THEN** cold load 派生恰好一份历史，不调用 provider、继续 truncation/pause-turn 或执行工具。

#### Scenario: Projection append acknowledgment is lost
- **WHEN** 某项历史展示的唯一 Timeline 来源可能已提交但 durable ACK 丢失
- **THEN** 按该来源的原 identity/payload exact 核对并同步，相同内容不重复、不同内容拒绝；不存在另一个 projection 文件的成功条件。

#### Scenario: Earlier attempt was discarded
- **WHEN** 较早 attempt 只有 transient candidate，较后 attempt 已接纳
- **THEN** 只展示 exact request/attempt 的已接纳 response，不通过文本或邻近记录认领候选。

#### Scenario: Candidate output precedes durable projection
- **WHEN** candidate 已向可撤回 live client 展示，Timeline durable ACK 尚未确认
- **THEN** candidate 仍可撤回，不提前发布 Accepted、后继 provider/工具或成功 terminal。

#### Scenario: Quarantined response is replayed
- **WHEN** 确定性 quarantine 非零，或早期 attempt 没有 admission
- **THEN** 不将其 candidate 变为 accepted/executable history；按 exact request/attempt 选择有效 response，保留原 diagnostic 语义。

#### Scenario: Tool-bearing response has later tool history
- **WHEN** response 后存在工具调用、结果及独立事件
- **THEN** canonical response 在其 anchor 和依赖边界恢复，工具历史只显示一次且不重新派发。

#### Scenario: Rewind or legacy response
- **WHEN** 当前分支经过 rewind 或 Surface 已 compaction，或读取无可验证 admission 归属的来源
- **THEN** 不复活被 rewind 的正文，也不从已压缩 Surface 反推 transcript；所选完整历史与原来源顺序一致，不猜测缺失 admission 归属，旧 schema 明确拒绝。

#### Scenario: Direct replay without writer authority
- **WHEN** child view、export 或 read-only reader 读取会话
- **THEN** 使用同一纯 projector，不取 writer lease、不写磁盘、不触发执行。

#### Scenario: Cursor intersects one projection record
- **WHEN** cursor 无法证明某个事实展开的全部通知已应用，或 lineage/projector 版本不匹配
- **THEN** 恢复有效的展示边界，完整投影该 response 或按当前分支重开窗口。已应用的实时事实保持原有顺序。

### Requirement: Minimal native scrollback preserves semantic lines and links

Grow minimal 模式将稳定条目提交到原生终端 scrollback 时 SHALL 以本次渲染的源行 provenance 区分软接续和硬换行，去除无语义的布局尾部填充，并保留已在 `BlockLine.content` 中的源末尾空格、可见文本、必要背景、宽字和 OSC 8 链接目标。生产者在生成 `BlockLine` 前已丢弃的源空白不属于可恢复范围。每个可见视图 epoch 的提交 SHALL 遵守 print-once frontier：终端写入报告成功后才标记条目已提交；失败时条目保持 live、布局重新测量。切换 root/child 视图后，当前 epoch 可重新打印该视图的已保留历史，旧 epoch 的打印仍保留在终端原生历史。不承诺部分终端写入后的重试恰好一次。

#### Scenario: Short structured text has no copied layout padding
- **WHEN** 短 YAML/Markdown 条目比终端宽度短并被提交
- **THEN** 原生复制内容不包含为布局填充的右侧空格或额外空行，必要的源空白仍保留。

#### Scenario: Long logical token wraps naturally
- **WHEN** 长路径或链接所在的下一渲染行由空 joiner 软接续、无重复可见装饰前缀，且前一行确实满宽
- **THEN** 终端在原生 scrollback 产生软折行，复制可得到未插入换行或补空格的原 token，即使折链跨过内部屏高分块。

#### Scenario: Decorated continuation cannot be losslessly native-wrapped
- **WHEN** 空 joiner 的续行重复绘制引用竖线、编辑路径缩进或其他不可选择的可见前缀
- **THEN** 提交保留该视觉行但保守使用硬换行，不把装饰前缀伪装成原 token 的无缝续接；该类复制不会承诺还原完整逻辑 token。

#### Scenario: Full-width source hard break is not joined
- **WHEN** 代码行刚好满宽但下一行来自硬换行，或 joiner 为一个空格/换行
- **THEN** 后一行不与前一行作为无分隔软接续，硬换行及源分隔语义保持。

#### Scenario: Wide glyph and truncation footer
- **WHEN** 行含 CJK/emoji 宽字或提交高度上限产生 footer
- **THEN** 宽字仅输出一次、列位置准确；footer 与前一行硬隔离，不继承被覆盖行的软折标记或链接。

#### Scenario: Linked text crosses a row boundary
- **WHEN** OSC 8 链接跨软折行、在边界结束或后面紧跟无链接文本
- **THEN** 终端可见字形与完整 URL/id 对齐，链接及时关闭且不泄漏到后续文字；pending wrap 不因中间控制序列丢失。

#### Scenario: Commit meets resize or writer failure
- **WHEN** 本次提交过程中终端尺寸改变，或 native writer 报错
- **THEN** 已开始的条目以一致的起始宽度计算行语义；失败条目不越过 frontier 且下一帧 live tail 重测，viewport/prompt 不多滚或跳行。

### Requirement: Kitty keyboard teardown has an owned reply fence

Grow 在正常终端退出中 SHALL 先确认输入 reader 不再消费 TTY，并收束已接受的渲染输出，然后发出已推入 Kitty keyboard flags 的 pop。仅当确实推入过 flags、输出可写且当前进程独占 TTY 输入时，SHALL 在仍为 raw mode 的状态下向该终端发送 DA1 查询，有界消费输入直至收到完整 DA1 回复，再关闭 raw mode。fence 的超时或 I/O 错误 SHALL 不阻止 best-effort 终端恢复；不得通过与存活 reader 并发读取来假装完成屏障。

#### Scenario: Late Kitty release on normal quit
- **WHEN** flags 已推入、用户正常退出，终端在旧 10 ms drain 窗口之后、DA1 回复之前发送 keyboard release
- **THEN** writer 帧先于 teardown，pop 先于 DA1；fence 消费 release 并在完整 DA1 后恢复 raw mode，release 不留给 shell。

#### Scenario: Silent or malformed DA1
- **WHEN** 终端不回复、只回复部分序列，或回复 DA2/CSI-u 而非完整 DA1
- **THEN** 不将其判为 fence 完成；到固定有限期限后仍关闭 raw mode、显示光标并返回，不无限等待。

#### Scenario: No Kitty flags
- **WHEN** 会话未成功推入 Kitty keyboard flags
- **THEN** 退出不发 pop 或 DA1，沿既有恢复路径结束。

#### Scenario: Input or output ownership cannot be established
- **WHEN** reader 停止确认超时、writer 无法安全收束、查询写入失败，或没有可用 TTY
- **THEN** 不与 reader 并发读 stdin，不执行不可靠的回复读取；仍执行可行的终端恢复并记录降级原因，退出不因 fence 增加无界等待。

#### Scenario: Forced exit remains fast
- **WHEN** 首次受控 OS 退出信号请求挂起退出，或 panic、显式紧急强退、第二次外部 OS 信号要求立即退出
- **THEN** 前者在成功挂起且条件满足时经过正常 fence；后者只做快速 best-effort teardown，不等待 reader、writer 或 DA1，且不声称挂起成功；普通重复 Ctrl+C 键盘事件不属于该强退路径。

### Requirement: Slash MRU snapshot writes obey the encoded input allowance
Slash MRU persistence SHALL reject encoded snapshots larger than 1,048,576 bytes before background handoff and before filesystem publication. Rejected snapshots SHALL leave the destination unchanged; a rejected handoff SHALL be reported to the controller so its store remains dirty for retry. Snapshots at or below the allowance SHALL retain atomic publication behavior.

#### Scenario: Snapshot fits the encoded allowance
- **WHEN** a serialized Slash MRU snapshot is at most 1,048,576 bytes
- **THEN** it may be handed to the background writer and is published as a complete atomic replacement

#### Scenario: Snapshot exceeds the encoded allowance
- **WHEN** a serialized Slash MRU snapshot is larger than 1,048,576 bytes
- **THEN** background handoff and filesystem publication reject it, preserve any existing destination, and the controller retains dirty state after the handoff failure

Evidence: `crates/codegen/pager/src/slash/mru.rs` (`MAX_STORE_BYTES`, `MruSnapshot::write`, `persist_async`, `snapshot_write_enforces_the_reader_byte_allowance_before_publication`) and `crates/codegen/pager/src/slash/mod.rs` (`SlashController::record_command_use`, exercised by `controller_rejects_oversized_snapshot_and_retains_dirty_state`).

### Requirement: Incomplete search bootstrap preserves index state
Session search bootstrap SHALL treat a missing or invalid summary inside an opened session directory, or a failure in any required Timeline read or index write, as an incomplete attempt. An incomplete attempt SHALL NOT prune existing index rows or publish a completed-bootstrap marker. After the source is repaired, a bootstrap recheck SHALL be able to rebuild the affected index row. Evidence: `crates/codegen/shell/src/session/storage/search.rs` (`reindex_all`, `SearchIndexJob::RecheckBootstrap`) and `crates/codegen/shell/src/session/storage/jsonl/mod.rs` (session summary enumeration).

#### Scenario: Missing or invalid summary
- **WHEN** bootstrap opens a session directory whose summary is missing, cannot be decoded, or cannot be validated
- **THEN** it fails the attempt before orphan pruning, preserves existing indexed rows, and leaves no completed-bootstrap marker

#### Scenario: Required Timeline or index operation fails
- **WHEN** a session's required Timeline read or index write fails during bootstrap
- **THEN** the attempt remains incomplete, existing index rows are not pruned, and no completed-bootstrap marker is published

#### Scenario: Recheck after source repair
- **WHEN** a failed bootstrap is followed by repair of the invalid summary or Timeline and a bootstrap recheck
- **THEN** the recheck indexes the repaired session and publishes the completed-bootstrap marker

### Requirement: Automatic recap is suppressed during reconnect
Pager SHALL NOT dispatch automatic recap requests while reconnect initialization or session reload is pending. Suppressed poll attempts SHALL remain no-ops and SHALL NOT record automatic retry backoff. A focus-return event during reconnect SHALL drop that away-period recap opportunity under the existing best-effort behavior. After reconnect completes, recap availability SHALL follow the replacement shell's refreshed capability; manual requests and a later away period SHALL use the normal admission path.

#### Scenario: Replacement disables recap while session reload is delayed
- **WHEN** the previous shell advertised recap, a replacement shell disables it, session reload is still pending, and the automatic recap poll fires
- **THEN** Pager sends no recap request and records no automatic retry attempt; after reload completes, the refreshed disabled capability remains authoritative

#### Scenario: Focus returns during reconnect
- **WHEN** focus returns after the recap threshold while reconnect is pending
- **THEN** Pager sends no automatic recap request and drops only that away-period opportunity; after reconnect, manual requests and a later away period follow the refreshed capability normally

### Requirement: Registered tool calls retain visible identity and terminal state

Shell SHALL give every registered tool input an explicit ACP start presentation and every tool output an explicit ACP projection with the original tool-call identity. Successful completed outputs SHALL close their rows; a backgrounded Bash output MAY remain in progress until its task finishes. Adding a new closed tool input or output variant SHALL require an explicit projection decision instead of silently falling through a wildcard.

#### Scenario: LSP and dynamic tool starts
- **WHEN** an LSP call or a dynamically registered tool starts
- **THEN** the Pager receives a start update identifying the actual operation or tool name, with the original raw input; neither starts as an anonymous `Tool call`.

#### Scenario: Context recall and dynamic tool results
- **WHEN** ContextRecall or a dynamic tool returns successfully
- **THEN** the same tool-call ID receives a Completed update with its result evidence, so the row stops running before the model turn ends.

### Requirement: Unified log appends coordinate with in-place trimming
Unified log writers SHALL acquire the opened log inode's exclusive advisory lock before appending a complete encoded entry, using the same lock that guards in-place trim rewrite and truncate. A trim encountering an active append SHALL yield under its existing nonblocking lock policy. An append encountering an active trim SHALL wait until that trim releases the lock before writing, so a successfully written line is not removed by that trim's truncation.

#### Scenario: Trim owns the inode while a writer appends
- **WHEN** trimming has locked the log inode and a writer starts an append before trimming rewrites and truncates it
- **THEN** the append completes after the trim releases the lock and remains after the retained tail

#### Scenario: Append owns the inode while trim is attempted
- **WHEN** a writer holds the inode lock for an append and another process attempts a nonblocking trim
- **THEN** that trim leaves the inode unchanged and may be retried on later maintenance

### Requirement: Unified log records have a bounded complete encoding
Unified log writers SHALL encode each JSONL record, including its terminating LF, within 65,536 bytes. Serialization SHALL stop before appending bytes that exceed this budget. An oversized record SHALL be replaced by a complete, valid diagnostic record identifying the omitted entry and the byte limit; no prefix of the rejected encoding SHALL be written.

#### Scenario: Entry fits the record budget
- **WHEN** a Shell or Pager log entry serializes to at most 65,536 bytes including LF
- **THEN** the writer appends that complete encoded entry unchanged.

#### Scenario: Entry exceeds the record budget
- **WHEN** a Shell or Pager log entry would exceed 65,536 bytes including LF
- **THEN** the writer appends one valid diagnostic JSONL record identifying `record_omitted` and the 65,536-byte limit, with no bytes from the rejected encoding.

#### Scenario: One oversized record has no line boundary
- **WHEN** an entry contains a message or context too large for the record budget
- **THEN** serialization memory remains bounded by the per-record budget and the persisted file receives the bounded diagnostic line with its terminating LF.

### Requirement: Explicit scroll log paths have exclusive writer ownership
A scroll log recorder opening an explicit target SHALL acquire a nonblocking exclusive advisory lock on the opened regular file before truncating it, and SHALL retain ownership while writing. If ownership is unavailable, the recorder SHALL disable itself without modifying the existing file. The existing non-regular target rejection and per-recorder byte limit SHALL remain in effect.

#### Scenario: Second recorder targets the same file
- **WHEN** one recorder owns an explicit scroll log path and a second recorder attempts to open that same file, including through a path alias resolving to the same file
- **THEN** the second recorder disables itself without truncating or writing, and the first recorder's complete records remain intact

#### Scenario: Ownership is released
- **WHEN** the owning recorder is dropped and another recorder opens the target
- **THEN** the later recorder can acquire ownership and begin a new recording using the existing truncate-on-first-record behavior

### Requirement: Child transcript file notices retain the export origin

An explicit `/export` or `/copy` file job started from a child Agent view SHALL snapshot that child's content, cwd, Agent identity and session identity. Admission and completion notices SHALL appear in that same child view even if the user switches to the parent before the job completes. A removed or rebound child SHALL NOT receive the old job's feedback; the file queue SHALL still advance.

#### Scenario: Minimal child export completes after a view switch

- **WHEN** `/export` is submitted from a Minimal child view whose content and cwd differ from its parent, then the user switches to the parent before the write completes
- **THEN** the file contains the child's transcript at the child's resolved path, the child receives saving and completion notices, and the parent receives neither notice

#### Scenario: Child is removed or rebound before completion

- **WHEN** the child view that submitted a file job is removed or bound to another session before the result arrives
- **THEN** the file job settles and the queue advances without publishing the old completion to a different view or session

### Requirement: Minimal transcripts retain the selected view owner

Minimal `/transcript` SHALL capture the selected root or child Agent view and session identity when invoked. Its incremental rendering, cwd/media resolution, external pager handoff and failure notices SHALL use that captured view across focus changes. A removed or rebound child SHALL NOT be replaced by a parent or another child with matching entry IDs.

#### Scenario: Child transcript survives a focus switch

- **WHEN** `/transcript` begins in a Minimal child view with content and cwd distinct from the parent, and focus returns to the parent during the build
- **THEN** every slice and the pager file use the child content and cwd; pager failure feedback targets the same child

#### Scenario: Captured child is removed or rebound

- **WHEN** the child view disappears or binds to a different session before the build finishes
- **THEN** the in-flight build is dropped without opening a pager or publishing feedback to another conversation

#### Scenario: Owner reload during a build

- **WHEN** the captured view enters session reload while its transcript is still being rendered
- **THEN** the old prefix is discarded and the build waits for that view's final state before restarting

### Requirement: Minimal transcript snapshots write outside the interactive loop
Minimal 全文 transcript 的渲染 SHALL 继续按每帧 8ms 预算分片；渲染完成后的 ANSI 临时快照文件 I/O SHALL 在后台阻塞任务执行，避免最终写入占用 UI 事件循环。

#### Scenario: Snapshot write is slow
- **WHEN** Minimal transcript 的完整 ANSI 正文已渲染且快照写入尚未完成
- **THEN** UI 事件循环继续处理输入和绘制；分页器请求只在完整私有快照写入成功后提交。

#### Scenario: A newer request replaces an in-flight write
- **WHEN** 旧 transcript 快照仍在后台写入时产生更新的 Minimal transcript 请求
- **THEN** 旧结果完成后被释放，不启动旧分页器；仅当前请求的完整快照可交给分页器。

#### Scenario: Original owner disappears or changes binding
- **WHEN** 快照写入完成时原 root、选中 child view 或 session identity 已不存在或不匹配
- **THEN** 丢弃并清理该快照，不将文件或错误反馈交给当前其他会话。

#### Scenario: Snapshot write fails
- **WHEN** 后台创建或写入 ANSI 快照失败
- **THEN** 清理未完成的私有临时文件，并将错误反馈给仍匹配的原 owner；UI 事件循环不等待磁盘操作。

### Requirement: Usage surfaces include auxiliary model consumption

`/usage` SHALL display the owning session's known main, child and Sideband model consumption in lifetime and resume segments, grouped by the frozen provider/model route. Full input plus output includes cache-hit input. Incomplete Sideband attempts SHALL preserve the lower-bound marker and prevent unknown cost from appearing exact. Sideband calls SHALL NOT increment the public main-loop turn count. Aggregate UI and headless usage SHALL retain the existing ownership and total-consumption semantics while carrying cache-field availability and coverage. Missing cache details with independently known totals SHALL NOT mark total consumption incomplete.

#### Scenario: Auxiliary calls across a resume

- **WHEN** a session's main loop, recap and memory Sidebands consume known tokens across two incarnations
- **THEN** `/usage` and the ordinary status projection include all three charges once, each in its proper segment and route group, while `numTurns` counts only main-loop rounds

#### Scenario: Auxiliary call with unknown usage

- **WHEN** a Sideband provider request completes or fails without trustworthy usage
- **THEN** `/usage` and headless reporting show recorded totals as an incomplete lower bound and do not present unknown cost as exact

#### Scenario: Structured usage retains cache availability
- **WHEN** 主调用、子 Agent 或 Sideband 的 usage 经 ACP/headless 投影，且缓存明细部分缺失
- **THEN** 结构化输出保留字段未知与显式零、已知缓存累计和覆盖分母；重连或恢复后不把缺失改为零，不公开额外的逐 Agent 明细。

### Requirement: Agent-local tasks end with their owner
Local background tasks that access an `MvpAgent` SHALL stop before the agent is destroyed, even when the agent's owning task is aborted while its `LocalSet` remains active.

#### Scenario: Abrupt owner task abort
- **WHEN** the task owning a leader agent is aborted with its local session supervisor and coordination work pending
- **THEN** those local tasks are cancelled before the agent's state is destroyed and cannot execute a later tick against the old agent.

### Requirement: Session picker list results belong to the latest visible fetch
Pager SHALL apply a session picker list result only when it belongs to the latest list fetch and a picker surface is still visible. Dismissal SHALL invalidate in-flight list results.

#### Scenario: Rapid successive fetches
- **WHEN** two list requests are issued and the older request completes last
- **THEN** only the newer result remains visible.

#### Scenario: Modal closes before a response
- **WHEN** an Agent session picker modal is dismissed while its list request is pending
- **THEN** the late response does not repopulate the closed modal or the welcome picker.

#### Scenario: Welcome closes before a response
- **WHEN** the welcome picker is dismissed while its list request is pending
- **THEN** the late response does not restore its entries or loading state.

### Requirement: Session picker list scope follows the visible owner
Pager SHALL request an Agent picker list using that visible Agent or child session's cwd. A list result SHALL update only the same visible picker and session binding that requested it. Relaxed-scope notices SHALL use the request cwd.

#### Scenario: Agent cwd differs from launch cwd
- **WHEN** a picker opens in an Agent whose session cwd differs from the app launch cwd
- **THEN** the list request uses the Agent session cwd, and the result's selection anchor and relaxed-scope notice use that same cwd.

#### Scenario: View or session binding changes before result
- **WHEN** the user switches Agent or child view, changes cwd, or rebinds the session while a list fetch is pending
- **THEN** the old result does not update the new visible picker, loading state, or toast.

### Requirement: Pending session pickers recover after owner switches
When a visible session picker remains loading after another view supersedes its list request, Pager SHALL issue a new request for the visible picker. A late result from the former owner SHALL NOT update the new picker.

#### Scenario: Switch between pending Agent pickers
- **WHEN** Agent A and Agent B have pending picker modals and focus switches between them
- **THEN** each newly visible pending modal receives a fresh list request bound to its own cwd; late results from the other modal do not replace its entries.

#### Scenario: Switch to a loaded picker
- **WHEN** focus moves to a picker whose list has already loaded
- **THEN** its entries remain available without an unnecessary refetch.

### Requirement: Agent teardown retires its session writers

When an `MvpAgent` is destroyed while its process runtime continues, it SHALL retire every primary and active child session actor it owns. Controlled suspension exit SHALL first confirm the tree's suspension boundary, then retire runtime resources without producing cancellation terminals or dismissing saved inputs. Other teardown SHALL retain its existing shutdown/failure meaning. A replacement agent SHALL not load the same session until the old writer has released its lease.

#### Scenario: Agent owner ends with resident sessions
- **WHEN** the Agent owner is dropped without a completed suspension handoff while primary or child session actors remain resident
- **THEN** each actor receives the existing shutdown command and the owner releases its handles without blocking the local event loop; this fallback does not claim a successful suspension.

#### Scenario: In-process leader replacement
- **WHEN** a leader generation is stopped and a replacement generation will load the same session
- **THEN** the replacement waits until the old session writer lease is released before loading; it does not overlap writers or treat an active lease as a successful load.

#### Scenario: Owner exits after suspension handoff
- **WHEN** the owned tree has a confirmed suspension boundary
- **THEN** guard/coordinator teardown releases resources without turning suspended children into cancelled tasks or starting new lifecycle Hook effects.

### Requirement: List layout queries respect cached item bounds
The Pager list layout cache SHALL report per-item geometry only for indexes represented by the cache, and SHALL support appending items to either fixed-height or variable-height layouts without panicking.

#### Scenario: Query outside an empty or populated cache
- **WHEN** a caller requests an item's virtual y or height at an index greater than or equal to the cached item count
- **THEN** the query returns no geometry instead of fabricating a position or height.

#### Scenario: Append to either layout representation
- **WHEN** incremental item heights are appended to a fixed-height cache
- **THEN** the cache count grows by the number of appended items and each appended item has height one.
- **WHEN** incremental item heights are appended to a variable-height cache
- **THEN** each height and its corresponding prefix sum are added consistently.

### Requirement: Scrollback search retains bounded pending work
Scrollback search SHALL retain at most one pending merged request while a worker scans and SHALL submit query updates without waiting for worker capacity. Its result identity SHALL continue to prevent an older scan from replacing the visible query result.

#### Scenario: Query burst during a scan
- **WHEN** a new corpus and several newer queries arrive before the worker can take pending work
- **THEN** the pending request retains the newest corpus and query, submission does not wait for scanning, and only the latest matching result is applied to the current search view.

#### Scenario: Search owner closes with pending work
- **WHEN** search closes while a scan or pending request exists
- **THEN** stop takes precedence over the pending request without waiting for worker notification capacity; the worker does not apply that pending request after closing.

### Requirement: File search results belong to the current query
Pager file search SHALL expose results only when they belong to the currently active query request. Submitting a new query SHALL immediately make prior results unavailable for display and selection.

#### Scenario: Previous query completes after dismiss and reopen
- **WHEN** a user dismisses file search, opens it again with another query, and the daemon publishes a snapshot from the previous query before processing the new request
- **THEN** the previous snapshot is not displayed or selectable, and results from the current request can be applied

#### Scenario: Previous query remains visible during an edit
- **WHEN** the active `@` query changes while an earlier daemon snapshot is still available
- **THEN** the old snapshot is cleared immediately and cannot be restored by a late poll

#### Scenario: Escape while a new query has no visible results
- **WHEN** a user presses Escape while an active `@` completion context has empty or pending results after a directory drill
- **THEN** Pager dismisses that context and its drill anchor, and a late result cannot reopen the dismissed query

证据：`crates/codegen/pager/src/views/prompt_widget/mod.rs` — `handle_key_inner`；`crates/codegen/pager/src/views/file_search/state.rs` — `start_query`, `poll`, `apply_results`；`crates/codegen/workspace/src/file_system/fuzzy.rs` — `FuzzyFileMatcherDaemon::set_query` 与结果快照的 `query_id`。

### Requirement: Fuzzy file-search submissions and teardown do not wait for worker capacity
Fuzzy file search SHALL submit the latest restart and query without waiting for the worker's notification channel or an ongoing filesystem walk. Closing its daemon SHALL not join the worker on the caller's thread and SHALL prevent pending requests from running after stop is observed.

#### Scenario: Slow walk with rapid input
- **WHEN** a worker is occupied while multiple restart and query updates arrive
- **THEN** submission remains nonblocking, only the newest pending restart and query remain, and the published result retains that query's request identity.

#### Scenario: Coalesced query and workspace status polling
- **WHEN** workspace fuzzy-search status polling starts after several query changes were coalesced by the worker
- **THEN** it waits for the latest query identity, does not publish an older query's result, and can publish the latest result without waiting for skipped worker generations.

#### Scenario: Search closes during worker activity
- **WHEN** the daemon is dropped with pending work or an active walk
- **THEN** stop supersedes pending work, the current walk is asked to cancel, and the caller returns without waiting for channel capacity or worker join.

### Requirement: macOS clipboard text subprocesses have bounded execution
macOS `pbpaste -Prefer txt` 文本读取 SHALL 使用有界子进程运行器：执行时间最多 5 秒，stdout 和 stderr 各最多 1 MiB，并在调用结束时回收其所属进程组；超时、任一流超限、启动或非零退出 SHALL 返回读取错误。

#### Scenario: Text command hangs or exceeds an output allowance
- **WHEN** `pbpaste` 超过 5 秒，或 stdout/stderr 任一流超过 1 MiB
- **THEN** 读取失败且所属进程组被回收，不继续无限等待或收集输出。

#### Scenario: Text command succeeds within budget
- **WHEN** `pbpaste` 在期限内以零状态退出且两条流均在限额内
- **THEN** 保留原有语义：空 stdout 返回无文本，非空 stdout 按 UTF-8 有损解码返回文本。

### Requirement: Invalid passive inquiry identities remain finite notices
Pager SHALL coalesce an incoming coordination notice into a passive inquiry row only when its structured audit and non-empty correlation ID provide a valid identity. A notice without valid identity SHALL remain visible as a finite raw notice and SHALL NOT enter passive running lifecycle. The scrollback upsert SHALL reject absent or empty identity without panicking or mutating state.

#### Scenario: Incoming notice has no structured audit or usable inquiry ID
- **WHEN** an incoming inquiry has missing or malformed structured audit data, or an empty correlation ID
- **THEN** Pager retains the original notice as a finite row and creates no passive coordination entry.

#### Scenario: Internal upsert receives absent or empty identity
- **WHEN** `upsert_coordination_row` receives a block without a coordination identity, or with empty source peer or inquiry ID
- **THEN** it returns without mutation and does not panic or create a running row.

#### Scenario: Valid inquiry identity
- **WHEN** a non-empty source peer ID and correlation ID accompany a valid audit
- **THEN** the existing correlated passive row behavior and running/terminal projection remain unchanged.

### Requirement: Flowchart class annotations preserve node meaning

Grow 的 Mermaid flowchart 静态预览 SHALL 在识别节点尾部 `:::class` 时保留节点原有 ID、形状和标签，并将已定义 `classDef` 的 `fill`、`stroke`、`color` 分别用于节点填充、边框和文字。节点的显式 `style` SHALL 优先于 class 样式；无法静态执行的交互类指令 SHALL 不变成伪节点。本要求只覆盖 `classDef` 与内联 `:::` 子集，不承诺完整 Mermaid class 语法。

#### Scenario: 带形状和 API 路径的 class 节点
- **WHEN** flowchart 包含 `PIN{machine claimed?}:::cond` 和 `CALL["POST /v1/items/{id}"]:::dark`，并定义对应 `classDef`
- **THEN** 预览保留菱形、矩形及完整标签，已定义的填充、边框和文字颜色体现在 SVG/PNG 中，不以 ID 或被截断的标签替代。

#### Scenario: 显式 style 与 class 并存
- **WHEN** 同一节点同时引用 `classDef` 并拥有显式 `style` 语句
- **THEN** 显式 `style` 继续决定该节点的有效样式，class 不在解析结束时覆盖它。

#### Scenario: 不支持的静态指令
- **WHEN** flowchart 含 `class`、`click`、`linkStyle`、`direction`、`accTitle` 或 `accDescr` 指令
- **THEN** 静态预览不将这些整行指令画成节点；本要求不意味着指令的交互、链接或方向语义已经实现。

#### Scenario: 样式值包含 SVG 属性定界字符
- **WHEN** `classDef` 或既有 `style` 的颜色值含引号、尖括号或 `&`
- **THEN** 输出 SVG 的颜色属性保持 XML 结构完整，不因该值新增属性或元素；有效普通颜色仍按原值显示。

目标实现入口：`third_party/mermaid-to-svg/src/parser.rs` — `parse_statements`、`try_parse_node`；`src/layout.rs` — `get_node_colors`；`src/svg_renderer.rs` — `render_text_lines` 与各节点形状渲染器。

### Requirement: Flowchart ampersand groups represent individual edges

Grow 的 Mermaid flowchart 静态预览 SHALL 把形状与引号之外、两侧有空白的 `&` 解释为节点组分隔符，将每对相邻组展开为笛卡尔积边；形状或引号内的 `&` SHALL 保留为标签内容，不得生成包含整组文本的伪节点。

#### Scenario: 分组连接和边链
- **WHEN** 输入为 `A & B --> C --> D & E`
- **THEN** 图中有 `A→C`、`B→C`、`C→D`、`C→E` 四条逻辑边，节点 ID 不包含 `A & B` 或 `D & E`。

#### Scenario: 标签中的字面 ampersand
- **WHEN** 输入含 `REP["GET /v1/items?sku=&status=READY"]:::dark`
- **THEN** 标签中的 `&` 保留，不拆成多个节点或边。

目标实现入口：`third_party/mermaid-to-svg/src/parser.rs` — `parse_edge_chain`、节点解析；`crates/codegen/mermaid/src/pure.rs` — `PureRustEngine::render`。

### Requirement: Flowchart group expansion is bounded before allocation

单个 flowchart 中由 `&` 节点组产生的逻辑边 SHALL 至多为 4096 条。解析器 SHALL 在构造超额边之前拒绝输入，并返回可由现有 Mermaid 错误路径处理的解析失败；失败 SHALL 不发布部分 SVG 或 PNG。

#### Scenario: 刚好达到预算
- **WHEN** 分组语句累计恰好展开 4096 条逻辑边
- **THEN** 解析阶段接受该展开，不因边数预算单独拒绝；后续布局和像素限制仍独立适用。

#### Scenario: 超过预算或乘积溢出
- **WHEN** 新组连接会使累计展开边数超过 4096，或组大小乘积无法安全计算
- **THEN** 在构造该组边之前返回解析失败；Pager 走现有渲染失败路径，不展示不完整图片。

目标实现入口：`third_party/mermaid-to-svg/src/parser.rs` — `Parser::parse_edge_chain`；`crates/codegen/pager/src/app/agent_view/mermaid_worker.rs` — 渲染失败处理。

### Requirement: Goal Active queued inputs are directly editable and retractable

Pager SHALL let the user edit or remove a still-pending queued message while Goal is Active through the queue item's existing edit and cancel actions, without selecting Stop Goal or Stop Turn. It SHALL distinguish a confirmed pending item from an optimistic submission and an already-running item, and SHALL report the Shell's authoritative result instead of treating local UI mutation as success.

#### Scenario: Edit a pending message during Goal execution
- **WHEN** Goal is Active, another turn is running, and the user selects `[edit]` or the queue edit key for a confirmed pending message
- **THEN** Pager enters protected editing only after the Shell confirms the hold; the current turn, subagents, and Goal lifecycle remain unchanged.

#### Scenario: Retract a pending message during Goal execution
- **WHEN** Goal is Active and the user selects `[cancel]` or the queue delete key for a confirmed pending message
- **THEN** successful authoritative removal makes the message disappear and prevents its later execution without opening a Goal／turn stop choice.

#### Scenario: Pending submission or stale row
- **WHEN** the selected row is still an optimistic echo, has already started running, was removed elsewhere, or changed version before an edit or remove request is confirmed
- **THEN** Pager does not claim the operation succeeded; it reconciles with the authoritative queue and preserves any unsaved editing text for recovery or explicit user action.

#### Scenario: Failed edit save
- **WHEN** the Shell rejects or cannot durably admit edited content
- **THEN** Pager keeps the editing draft and shows a failure; it does not silently return to normal composer mode or send the old text as the edit result.

#### Scenario: Turn-stop shortcut remains distinct
- **WHEN** the user confirms the global Quit gesture with two Ctrl+D presses within the confirmation window without selecting a queued item action
- **THEN** Pager requests session-tree suspension, preserves admitted queued messages, and does not infer queue withdrawal or a Goal/turn cancellation; explicit Stop Turn/Stop Goal actions remain separate.

### Requirement: Minimal frames render the selected Agent view

When a root Agent selects a child view and has no root permission pending, Minimal SHALL use that child's prompt, controls, live tail, viewport measurements and native scrollback commit frontier for the whole frame. Root permissions SHALL temporarily retain root ownership. The selected view SHALL remain the input owner and the rendering owner together; a missing or rebound child SHALL NOT cause a child input with root rendering.

#### Scenario: Selected child has different content

- **WHEN** a child with a distinct prompt, running tail and finalized history is selected from a root Agent
- **THEN** Minimal measures, commits and draws the child's content and controls without committing new root entries as the child's history.

#### Scenario: Switch away and return

- **WHEN** Minimal switches between a root and a child whose histories were each already printed in an earlier visible epoch
- **THEN** it clears the old visible screen, reprints the selected view's retained history through that view's commit frontier, and draws its own live prompt; older native terminal scrollback remains historical.

#### Scenario: Root permission interrupts child selection

- **WHEN** a root permission arrives while a child remains selected
- **THEN** input and the entire Minimal frame use the root permission owner until it resolves, then return to the selected child.

#### Scenario: Child disappears or is rebound

- **WHEN** the selected child key no longer resolves to that child view or its session binding changes
- **THEN** Minimal does not reuse the former child's committed frontier or render its content for another owner; a missing child key falls back to root input and rendering.

#### Scenario: Native clear or commit fails during a switch

- **WHEN** the terminal cannot clear for a new owner or a new owner's native block write fails
- **THEN** Minimal does not mark missing content as committed; it retries the failed boundary on a later frame and keeps the failed block in the live tail.

### Requirement: Pinned rewind history reads have bounded and visible failure
Pinned rewind metadata and full-history reads SHALL reject a nonblank record above 64 MiB, a scan above 256 MiB, or more than 50,000 records before accepting a partial history projection. A pinned read SHALL not block the async request executor while scanning the file. Failed or cancelled scans SHALL retain the pinned source and live points for a later retry.

#### Scenario: Oversized pinned record or scan
- **WHEN** a pinned rewind record exceeds 64 MiB, a scan exceeds 256 MiB, or a scan has more than 50,000 records
- **THEN** metadata and full-history reads fail without merging a valid prefix or treating the file as empty.

#### Scenario: Cancelled read
- **WHEN** a metadata or full-history request is cancelled while its blocking scan remains in progress
- **THEN** another scan cannot seek the same pinned source until the worker releases its read ownership, and the source remains available for retry.

#### Scenario: Damaged nested snapshot
- **WHEN** metadata encounters a record whose nested snapshot shape cannot be loaded as a rewind point
- **THEN** the picker request fails instead of claiming that checkpoint has no file changes.

#### Scenario: Picker failure feedback
- **WHEN** metadata scanning fails for the active pinned source
- **THEN** the points request reports an error to the client; the current rewind interaction closes, restores its draft, and shows failure rather than a conversation-only choice.

### Requirement: Rewind execution feedback belongs to its source session binding
The client SHALL carry the source session ID and binding epoch with an executing rewind. A result for the same binding SHALL reconcile its committed success or explicit rejection with that Agent view even when another view is active. A result for an obsolete binding SHALL NOT mutate the replacement transcript, composer, inline editor or rewind overlay; it SHALL visibly report the previous session's confirmed success, explicit rejection or unknown transport outcome. A confirmed success outside its original binding SHALL direct the user to reload that session for an authoritative projection.

#### Scenario: Source binding remains active
- **WHEN** an execution result arrives after the user switches to another view without unbinding its source session
- **THEN** the result reconciles against the owning Agent's unchanged binding.

#### Scenario: Source binding is replaced
- **WHEN** an execution result arrives after its Agent unbinds or binds another session
- **THEN** the replacement view's transcript, overlay and draft remain unchanged and a previous-session notice describes the result.

#### Scenario: Same session ID is rebound
- **WHEN** the source session ID is unbound and later rebound before an execution result arrives
- **THEN** the old binding's result does not mutate the new binding and the user is told to reload or verify the session.

#### Scenario: Session changes during inline resubmit
- **WHEN** a binding change interrupts an executing inline-edit rewind
- **THEN** the old pending resubmit cannot be sent into the replacement binding, the old rewind overlay cannot appear there, and unsent draft/edit text remains in the local composer.

#### Scenario: Execution response is lost
- **WHEN** transport or response parsing fails after an execution was sent
- **THEN** the client reports an unknown outcome and directs verification rather than asserting that no rewind committed.

### Requirement: Textual image placeholders do not load files

Pager and Shell SHALL treat a numbered image placeholder in text as an anchor only. They SHALL NOT infer an image attachment by opening the path embedded in that text. Image bytes SHALL enter through an explicit attachment admission path.

#### Scenario: Placeholder without attachment
- **WHEN** submitted text contains `[Image #N: <path>]` without a corresponding image attachment
- **THEN** the model-visible text retains the numbered anchor without the path, and the path is not opened to synthesize an attachment.

#### Scenario: Placeholder with attachment
- **WHEN** submitted text contains a numbered image placeholder and the client submits image content as an attachment
- **THEN** the numbered anchor and attachment content remain available without re-reading the path from placeholder text.

### Requirement: Passive inquiry rows converge by participant and phase

Pager SHALL correlate an incoming passive inquiry row by structured source peer and inquiry ID. Received, approved and terminal facts SHALL advance that row monotonically without consuming the primary turn's tool state. A lower phase or equal-phase replay SHALL NOT replace a newer live projection; terminal state SHALL remain final. A distinct peer with the same inquiry ID SHALL own a distinct row.

#### Scenario: Approval arrives before an older start
- **WHEN** a valid approval notice is displayed and a delayed start for the same source peer and inquiry ID arrives
- **THEN** the existing row retains approval detail and identity without a second row.

#### Scenario: Completion precedes older notices
- **WHEN** a terminal inquiry outcome arrives before start or approval and those older notices later arrive live or by replay
- **THEN** the terminal row remains final and is not duplicated or restarted.

#### Scenario: Parent and child sources interleave
- **WHEN** distinct source peers deliver notices carrying the same inquiry ID in alternating order
- **THEN** each peer's row advances independently and neither consumes the other's completion.

### Requirement: Pre-session command discovery has a bounded execution boundary

Pre-session non-chat `grow/commands/list` SHALL perform folder-trust resolution and plugin, skill, and workflow discovery in the shared single-permit blocking worker under a five-second deadline that includes waiting for capacity. A timeout SHALL NOT claim to interrupt an already-running filesystem operation. Chat catalog requests and live-session command requests SHALL retain their existing paths without this pre-session discovery.

#### Scenario: Pre-session discovery remains blocked after timeout
- **WHEN** pre-session command discovery remains blocked beyond its deadline and another pre-session listing arrives
- **THEN** the first request returns an RPC error, its worker retains the shared discovery permit until it exits, and the later request cannot start an additional scan beyond the concurrency bound

#### Scenario: Pre-session discovery fails or times out
- **WHEN** the discovery worker fails or the deadline expires
- **THEN** `grow/commands/list` returns an RPC error rather than a successful empty command catalog

#### Scenario: Discovery completes with no commands
- **WHEN** all pre-session scans finish successfully and find no commands
- **THEN** the request returns the existing successful empty catalog shape

#### Scenario: Chat and live-session command paths
- **WHEN** `kind="chat"` or `sessionId` selects its existing early-return branch
- **THEN** the request bypasses pre-session plugin, skill, and workflow discovery and preserves its existing response behavior

### Requirement: Agent configuration modal discovery does not block the event path

Pager SHALL display the agent configuration modal immediately while its filesystem-backed catalog loads in a bounded background worker. A timed-out or failed scan SHALL report failure in the modal without making the UI wait for the underlying filesystem call to finish. A result SHALL apply only to the modal instance that requested it.

#### Scenario: Discovery stalls
- **WHEN** opening the modal starts a filesystem scan that remains blocked
- **THEN** the modal opens and remains dismissible, other UI events remain responsive, and the request eventually reports a load error while the worker keeps its execution permit until exit.

#### Scenario: Modal closes and reopens before an older scan completes
- **WHEN** a first modal instance is closed, another instance opens, and the first scan later returns
- **THEN** the old result does not overwrite the newer modal's state.

#### Scenario: Configuration editor returns
- **WHEN** an external editor completes while the modal is still open
- **THEN** catalog refresh runs through the same bounded worker and retains modal identity.

### Requirement: Minimal passive inquiry frontier follows typed terminal phase

Minimal Pager SHALL retain a passive inquiry row in its live region while its phase is Received or Approved, regardless of the primary turn's animation state. It SHALL commit the row to native scrollback only after the row reaches Terminal.

#### Scenario: An inquiry progresses while the primary turn is idle
- **WHEN** a passive row is Received or Approved and the primary turn is idle
- **THEN** the row remains live and can accept a later terminal update before print-once commit.

#### Scenario: Inquiry reaches terminal
- **WHEN** the row's typed phase becomes Terminal
- **THEN** Minimal may commit it to native scrollback regardless of the primary turn state.

### Requirement: Switch Agent discovery does not block Pager input

Pager SHALL construct a prompt and open the `/agent` picker without filesystem-backed Agent discovery on the UI event path. The picker SHALL immediately offer built-in Agents and refresh from a bounded background scan of normal and plugin definitions. A failed or timed-out scan SHALL preserve the valid built-in choices; a late result SHALL apply only to the Agent view, session binding, and picker request that initiated it. Workflow Run children SHALL use their frozen Agent snapshot without a live scan.

#### Scenario: Filesystem-backed discovery stalls
- **WHEN** the user opens an Agent view or `/agent` picker while definition discovery remains blocked
- **THEN** prompt creation and picker input remain responsive, built-in choices remain selectable, and the request reports a finite failure after its deadline while the worker retains its permit until exit.

#### Scenario: Picker changes before discovery returns
- **WHEN** the user closes or replaces the picker, changes the Agent view's session binding, or opens a newer picker before an older scan finishes
- **THEN** the old result does not reopen or replace the current picker or catalog.

#### Scenario: Workflow child opens Agent picker
- **WHEN** a Workflow Run child has frozen Agent names
- **THEN** its picker lists exactly that snapshot and starts no live discovery.

### Requirement: Unified log disk writes do not block producers
Shell and Pager unified-log producers SHALL enqueue complete bounded records without waiting for a filesystem append, an inode lock, or trim. The process-local queue SHALL have a fixed record count and record byte bound. Overflow SHALL be observable as a coalesced diagnostic loss count; it SHALL NOT block a caller indefinitely or silently claim delivery. Snapshot and normal shutdown SHALL use a bounded flush wait and SHALL NOT claim to cancel an OS write already in progress.

#### Scenario: Filesystem append remains blocked
- **WHEN** the unified-log worker is held inside a slow append or inode lock
- **THEN** producer calls return after enqueue or bounded-queue overflow without waiting for that write.

#### Scenario: Queue saturates and later drains
- **WHEN** the worker falls behind enough to fill the queue and later resumes
- **THEN** dropped records are counted and a complete diagnostic record reports the coalesced loss before subsequent accepted records.

#### Scenario: Snapshot or shutdown meets a blocked worker
- **WHEN** a flush barrier cannot enter or cross the queue within its deadline
- **THEN** the caller stops waiting and does not claim all queued records were written.

### Requirement: Unified log appends enforce the shared file limit
Each Grow unified-log append SHALL check the live opened inode's length while holding the same exclusive advisory lock as in-place trimming. If the complete append would exceed 5 MiB, the writer SHALL retain only the most recent complete JSONL lines from the existing bounded trim window before appending. The writer SHALL refuse an append that still cannot fit or whose inode cannot be safely trimmed. A completed Grow append SHALL NOT leave a valid shared log larger than 5 MiB; this guarantee assumes other appenders honor the same advisory lock.

#### Scenario: Several writers cross the capacity threshold
- **WHEN** independent Grow writers append enough complete records to cross 5 MiB between maintenance ticks
- **THEN** each completed append leaves the shared inode within 5 MiB and the retained tail consists of complete lines followed by the new record.

#### Scenario: Existing tail cannot be trimmed safely
- **WHEN** the append would exceed 5 MiB and the bounded trim window has no complete line boundary, or on Unix the path no longer names the locked inode
- **THEN** the append is rejected without increasing that inode's length.

### Requirement: Kitty overlay conversion bounds created output
On Unix, the spawned `sips` converter SHALL inherit a 100,000,000-byte process file-size limit before it writes output. The Rust PNG fallback SHALL accept at most 100,000,000 encoded result bytes, including an exact-fit result. Converter failure at either limit SHALL produce no converted preview bytes and release owned temporary files. These limits SHALL NOT be described as a bound on source decode memory or direct terminal rendering.

#### Scenario: Converter writes beyond its artifact limit
- **WHEN** the `sips` child attempts to grow an output file past 100,000,000 bytes
- **THEN** its write fails or the child terminates without creating a larger file, and Grow rejects and cleans up the conversion.

#### Scenario: Rust encoder crosses its output limit
- **WHEN** the PNG encoder writes an exact-limit result or attempts one more byte
- **THEN** the exact-limit result is accepted, while overflow fails without extending the result buffer or returning a converted preview.

### Requirement: Pager clipboard metadata probes have a caller deadline
On macOS, Pager SHALL run native clipboard change-count and image-type snapshot probes on one bounded background worker. Pager callers SHALL wait at most 10 ms for AppKit initialization and native messaging; a missed deadline or unavailable worker SHALL return unknown metadata. Late results SHALL NOT be applied to a newer probe. The native worker SHALL retain at most one queued probe beyond the active call. Explicit image reads SHALL use the bounded subprocess transfer path and SHALL NOT read image data through AppKit.

#### Scenario: Native metadata call stalls
- **WHEN** AppKit initialization or an Objective-C clipboard message does not return promptly
- **THEN** the Pager caller receives unknown metadata within its deadline, remains interactive, and a later probe may retry without spawning another native worker.

#### Scenario: Paste arrives during a native metadata stall
- **WHEN** a native metadata probe holds the pasteboard lock during an explicit image paste
- **THEN** image acquisition proceeds through the independent deadline-bound AppleScript subprocess path without waiting for the metadata lock.

#### Scenario: A metadata reply arrives after the caller's deadline
- **WHEN** a timed-out native probe finishes after another probe has started
- **THEN** its reply is discarded and cannot replace the newer probe's metadata.

### Requirement: Local draft quarantine retention is bounded
Local draft quarantine SHALL retain at most 64 regular-file or symbolic-link entries and at most 16 MiB in total. When either limit is exceeded, it SHALL delete the oldest quarantined entries first; entries with equal or unavailable modification times SHALL be ordered by filename. Symlinks SHALL be measured by their own metadata and SHALL not be followed. Other non-regular entries SHALL not be counted.

#### Scenario: Quarantine exceeds the file count
- **WHEN** a local draft is quarantined while the quarantine directory contains more than 64 regular-file or symbolic-link entries
- **THEN** the oldest files are removed until at most 64 remain, with filename ordering deciding equal-time entries

#### Scenario: Quarantine exceeds the byte budget
- **WHEN** a local draft is quarantined and regular-file plus symbolic-link metadata bytes exceed 16 MiB
- **THEN** oldest entries are removed until retained bytes are at most 16 MiB, even if the remaining entry count is below 64

#### Scenario: Quarantine timestamps are unavailable or tied
- **WHEN** multiple quarantine entries have equal or unavailable modification times
- **THEN** reclamation order is resolved by filename and is independent of directory enumeration order

#### Scenario: Symlink and other special quarantine entries
- **WHEN** the quarantine directory contains a symlink or another special entry
- **THEN** reclamation counts a symlink using its own metadata without following it, ignores other special entries, and continues to apply both limits

### Requirement: Image viewer loading owns an aggregate memory reservation

Background image viewer loads SHALL acquire a process-wide reservation before copying encoded source bytes and before allocating conversion workspace or output. The reservation SHALL cover conservatively budgeted in-process conversion memory and the actual retained encoded buffers, and SHALL remain owned by a loaded viewer or undelivered result until that owner is dropped. Admission failure SHALL complete the current viewer as a failed preview without blocking the input thread or installing partially loaded bytes.

#### Scenario: Concurrent viewers approach the process allowance

- **WHEN** retained viewer buffers and in-flight conversions would exceed the aggregate allowance
- **THEN** the next load fails before its unreserved allocation, while existing viewers remain usable and input remains responsive.

#### Scenario: Viewer closes or a stale result is discarded

- **WHEN** a viewer closes/reopens or a delayed background result no longer matches its target owner
- **THEN** its reservation is released with the dropped viewer/result, and that result cannot replace the current viewer.

#### Scenario: Conversion fails after admission

- **WHEN** decoding or conversion fails after source admission
- **THEN** temporary reservation is released and the viewer settles through the existing failed-preview path.

### Requirement: Debug firehose is a bounded attributed stream

When enabled, the debug firehose SHALL write complete lines to one selected file with role, process ID and session ID attribution; payload line breaks SHALL be escaped inside their record. Its producer SHALL enqueue without filesystem I/O through one bounded process queue and one disk worker. Each complete line SHALL be at most 65,536 bytes and the queue SHALL hold no more than 64 records. Oversized lines SHALL end with a truncation marker; queue overflow SHALL be observable as a coalesced loss marker when writing resumes. A bounded flush SHALL wait for previously accepted records without claiming to cancel a blocked OS write or guarantee durable sync.

#### Scenario: Concurrent sessions

- **WHEN** several sessions and fallback events produce debug records
- **THEN** the one selected stream contains independently attributable complete lines without creating per-session writer workers or files.

#### Scenario: Producer outpaces disk

- **WHEN** disk writing stalls and the pending queue fills
- **THEN** producers return without waiting for disk and the next successful write reports the number of lost records.

### Requirement: Debug firehose retains a bounded complete-line tail

Each cooperating debug writer SHALL lock the opened inode exclusively, check its live size and keep the file at or below 32 MiB after a completed append. An overflowing append SHALL retain only complete recent lines from a bounded tail before adding the new complete record. The writer SHALL detect path replacement before append and reopen or drop rather than knowingly write to a detached descriptor. Age-based cleanup of legacy per-session files SHALL spare cooperating open writers.

#### Scenario: Shared path reaches its ceiling

- **WHEN** multiple Grow processes append enough complete records to exceed 32 MiB
- **THEN** each completed append preserves complete recent lines and the shared file does not exceed the ceiling.

#### Scenario: Selected path is replaced

- **WHEN** the debug path no longer names the worker's opened inode before its next append
- **THEN** the worker reopens the selected path or drops the record without continuing on the known detached inode.

### Requirement: Non-macOS clipboard image work has an in-process allowance
Non-macOS arboard image reads SHALL hold one process-wide permit through read and PNG encode, including after a caller timeout. Grow SHALL reject returned RGBA images over 16,000,000 pixels before PNG encoding, and SHALL refuse PNG output over 50,000,000 bytes. The limits SHALL NOT be described as a bound on platform RGBA allocation before `get_image` returns.

#### Scenario: Timed-out image reader remains active
- **WHEN** an arboard image worker has not returned by the caller deadline and a second image read starts
- **THEN** the second read does not start another in-process image worker while the first remains active.

#### Scenario: Oversized RGBA image or PNG output
- **WHEN** returned dimensions exceed the pixel allowance or PNG encoding would exceed the output allowance
- **THEN** Grow returns an error without retaining an over-limit encoded image.

### Requirement: Linux clipboard image helper capture is bounded
Linux CLI image fallback SHALL retain at most 50,000,001 stdout bytes, and SHALL reject an image whose output exceeds 50,000,000 bytes. A failed or over-limit helper SHALL not be reported as an empty clipboard image.

#### Scenario: Helper writes beyond the image allowance
- **WHEN** a Linux clipboard helper writes more than 50,000,000 image bytes
- **THEN** Grow reports an over-limit error and reaps or kills the helper within the existing deadline.

### Requirement: Subagent permission groups preserve their source epoch

Pager SHALL append or merge subagent permission events into a permission group only when the source permission epoch matches that group's epoch. Membership mutation SHALL be mediated by the scrollback state path that owns and compares those epochs; an event from an older or newer epoch SHALL NOT alter the group.

#### Scenario: Append within the active epoch
- **WHEN** a permission event is appended while its source epoch matches the active group
- **THEN** the group retains the event and invalidates its rendered projection.

#### Scenario: Append across an epoch boundary
- **WHEN** a permission event from a different epoch is offered to an existing group
- **THEN** the group remains unchanged and the state handles the event in the appropriate current group.

#### Scenario: Reconnect merge crosses a terminal boundary
- **WHEN** reconnect tail groups are merged and a source group's epoch differs from the destination group's epoch
- **THEN** their members remain separate and no event crosses the terminal boundary.

### Requirement: Subagent permission audit details are bounded and redacted

Live and durable subagent permission audit projections SHALL use the same bounded, redacted access summary and harness-owned decision reason. They SHALL NOT expose raw access detail or free-form classifier prose. The visible summary SHALL retain the tool identity and access kind where available; request arguments, paths, commands, URL credentials, path, query and fragment SHALL remain redacted. The projected access summary SHALL be at most 240 bytes, including its tool identity.

#### Scenario: Live permission decision contains sensitive request data
- **WHEN** a subagent permission decision contains a command, path, MCP arguments, URL credentials, or classifier prose with sensitive content
- **THEN** the live Pager detail displays only bounded redacted audit fields and contains none of the raw request or classifier prose.

#### Scenario: Permission decision is replayed
- **WHEN** Pager reconstructs the same decision from durable session updates
- **THEN** it displays the same bounded redacted audit projection as the live notification.

### Requirement: Pager validates permission selection against the queued request

Pager SHALL accept a permission selection only when its option ID belongs to the exact front request in the active Agent's permission queue. It SHALL perform this check before removing the request, sending a response, changing session permission mode, or applying any other selection side effect. An invalid selection SHALL leave the request queued and its response channel open, with no permission-mode change.

#### Scenario: Selection ID was not offered for the front request
- **WHEN** a selection names an option ID absent from the front request, including the global Always Approve ID on a child request
- **THEN** Pager leaves the queue and session mode unchanged and sends no response.

#### Scenario: Selection ID belongs to the front request
- **WHEN** a selection names an option ID offered by the front request
- **THEN** Pager handles it using the existing response, queue-transition, and applicable mode-change behavior.

### Requirement: Pager permission routing requires an exact session owner

Pager SHALL admit an ACP permission request only when its session ID exactly matches a registered root session or registered child view. The startup fallback used to route ordinary notifications to an active root whose session ID has not yet been assigned SHALL NOT apply to permission requests. An unmatched request SHALL be cancelled without being queued or changing session permission mode.

#### Scenario: Stranger permission arrives during root startup
- **WHEN** a permission request carries an unmatched session ID while the active root has no assigned session ID
- **THEN** Pager cancels the request and does not queue it on the active root.

#### Scenario: Benign update arrives during root startup
- **WHEN** an ordinary session update arrives before the active root's session ID is assigned
- **THEN** Pager retains the existing startup routing behavior for that update.

#### Scenario: Exact root or registered child requests permission
- **WHEN** a permission request carries an exact registered root or child session ID
- **THEN** Pager routes it to the owning root interaction queue using the existing behavior.

### Requirement: Terminal image escape buffers have a strict output budget
Grow SHALL construct each iTerm2 or Kitty image-upload escape buffer, and each buffered inline-media draw or clear accumulator, with no more than 100,000,000 serialized bytes, including protocol headers and chunk framing. Accumulators SHALL share that budget across placements, obsolete-ID clears, and recursively drained agent/subagent clear state; dashboard stale clears SHALL also reserve space for the popup inline-media output they precede. Grow SHALL reject an image upload whose complete escape output does not fit and SHALL NOT return a partial upload sequence. Grow SHALL encode into the bounded output buffer without first materializing a full-size base64 string. This budget covers Grow-owned escape output only and SHALL NOT be described as limiting terminal-process decode or cache memory. Fixed-size modal/subsession clears written directly to stderr and unrelated notification escapes are separate output paths, not members of the inline-media buffer budget.

#### Scenario: Kitty upload fits the output budget
- **WHEN** the complete Kitty upload escape sequence is at most 100,000,000 bytes
- **THEN** Grow returns the complete sequence with its existing chunk framing and transmission semantics

#### Scenario: Image upload exceeds the output budget
- **WHEN** Kitty or iTerm2 framing plus encoded image data would exceed 100,000,000 bytes
- **THEN** Grow returns no image upload sequence and does not retain or expose a partial sequence

#### Scenario: Buffered inline-media accumulator exceeds the output budget
- **WHEN** appending another complete placement or clear escape would make its buffered inline-media accumulator exceed 100,000,000 bytes
- **THEN** Grow omits that escape atomically and keeps the accumulator within the limit

#### Scenario: An old Kitty image clear does not fit
- **WHEN** the current frame has no room for an old Kitty image's complete clear escape
- **THEN** Grow leaves the clear out of the frame and retains its image ID for a later clear attempt

#### Scenario: Recursive or dashboard clear aggregation exceeds the output budget
- **WHEN** own, child, or another dashboard agent's Kitty clear does not fit the shared clear budget
- **THEN** Grow retains that image ID for a later clear attempt and emits no bytes beyond the budget

#### Scenario: Terminal decodes an accepted image
- **WHEN** a terminal receives an image escape sequence returned by Grow
- **THEN** Grow's output limit makes no claim about memory allocated by the terminal to decode or cache that image

### Requirement: Inline-media loading has bounded worker and payload admission
Pager SHALL perform inline-media filesystem reads and image preparation off the UI thread. It SHALL admit at most two such workers process-wide, at most two pending paths per AgentView, read at most 16 MiB of source bytes per path, and retain at most 16 MiB of prepared bytes per completion. Preparation may use its existing transient 100 MB conversion-output allowance per worker; output over 16 MiB SHALL be discarded before mailbox admission. A request rejected only because of worker or pending saturation SHALL remain eligible for a later render retry. Genuine read or preparation failures SHALL retain the existing bounded rename-race retry and failed-path behavior. A result from a mailbox detached at a session boundary SHALL NOT enter the replacement session's cache.

#### Scenario: Worker capacity is saturated
- **WHEN** an inline-media path is requested while both worker permits are occupied
- **THEN** Pager does not block the UI, does not mark the path pending or failed, and may request it again on a later render

#### Scenario: Per-view pending capacity is saturated
- **WHEN** an AgentView already has two inline-media paths pending
- **THEN** another path is not admitted or marked failed and remains eligible for a later render retry

#### Scenario: Source or prepared image exceeds the byte limit
- **WHEN** source bytes or prepared image bytes exceed 16 MiB
- **THEN** Pager does not retain those bytes in a completion mailbox or CPU cache

#### Scenario: Session changes during inline-media loading
- **WHEN** a worker completes after its AgentView has reset the inline-media loader
- **THEN** the completion remains in the detached old mailbox and cannot populate the replacement session cache

### Requirement: Cold replay paint work is bounded by a visible progress cadence
While a visible session is replaying historical notifications, Pager SHALL apply a minimum 100 ms interval between automatically requested paints from ACP replay, animation deadlines, and periodic UI maintenance, unless the configured interval is slower. History SHALL be consumed in order as quickly as processing allows and SHALL become visible at the eligible paint boundaries without simulated playback delays. During the visible session's loading window, ordinary keys, paste and mouse input SHALL NOT edit the composer, submit or queue prompts, invoke commands or change the followed scroll position. The existing global Quit shortcut (Ctrl+D by default) SHALL remain available through its existing confirmation and suspension path, and terminal resize SHALL continue to update layout. An existing draft SHALL survive the loading window. When the session-loaded boundary arrives, Pager SHALL return to normal input and configured paint cadence and show the final replay state and prompt without waiting for another replay interval. The paint policy SHALL NOT drop notifications, reorder replay, or admit a prompt before the existing load barrier.

#### Scenario: Long history streams faster than painting
- **WHEN** a visible cold session receives many historical notifications while `loading_replay` is true
- **THEN** notifications continue to be processed in order without playback delays and eligible automatic paints show the advancing history with at least a 100 ms interval.

#### Scenario: User types during replay
- **WHEN** ordinary keys, Enter, paste or mouse input arrive while the visible session is loading
- **THEN** the input is ignored without editing an existing draft, queuing a prompt, dispatching a command or changing the followed history position.

#### Scenario: User quits or resizes during replay
- **WHEN** the user presses the global Quit shortcut during loading or the terminal is resized
- **THEN** Quit uses its existing confirmation and suspension path, and resize updates the layout without enabling ordinary input.

#### Scenario: Replay completes
- **WHEN** the session-loaded boundary ends `loading_replay`
- **THEN** the final history and preserved draft use the normal configured paint cadence rather than waiting for a pending replay-only interval, and ordinary input becomes available again.

### Requirement: macOS clipboard transfer files have a per-file write budget
macOS clipboard AppleScript subprocesses SHALL inherit a regular-file size limit no greater than 50,000,000 bytes. Format fallback SHALL catch image coercion failures only; once coercion succeeds, transfer-file open/write/close failures SHALL propagate as an image-read error and the owned private temporary directory SHALL be cleaned. This bounds each file, not aggregate temporary storage, helper/AppKit memory, or later image decoding.

#### Scenario: Transfer file exceeds the write budget
- **WHEN** an AppleScript subprocess attempts to write more than 50,000,000 bytes to one transfer file
- **THEN** the write cannot extend that file beyond the limit, the clipboard operation returns an error, and its private temporary directory is removed.

#### Scenario: Transfer file fits the write budget
- **WHEN** an AppleScript subprocess writes at most 50,000,000 bytes to one transfer file
- **THEN** the child file-size limit does not prevent the write and existing clipboard result handling remains available.

### Requirement: Local draft filesystem latency does not block Pager interaction

Pager SHALL perform local-draft cwd resolution, load, rekey, write, remove, and quarantine I/O outside its input and paint event loop. A stalled draft filesystem operation SHALL NOT delay key handling or drawing. Ordered worker commands SHALL preserve prompt-RPC invalidation before a later local draft write. A recovered draft SHALL apply only to its still-current agent/session/cwd binding and only when live unsent input has not superseded the load. Normal quit SHALL wait for a checkpoint of the latest eligible draft and pending invalidations; a filesystem failure SHALL retain retry intent without a busy loop.

#### Scenario: Slow draft store during editing
- **WHEN** a draft read or write is held by a controlled slow filesystem operation while the user types
- **THEN** Pager continues to handle and draw the new input, and the eventual disk completion cannot replace that newer input.

#### Scenario: Prompt ownership changes while disk work is pending
- **WHEN** a prompt RPC transfers draft ownership while an older write or load is in flight
- **THEN** invalidation is ordered after old work, a stale recovery cannot restore submitted text, and a subsequent new draft can persist without being deleted by the old invalidation.

#### Scenario: Quit with pending draft work
- **WHEN** Pager quits while the latest eligible draft or invalidation is still pending
- **THEN** its checkpoint waits for the ordered worker outcome and does not report a successful normal exit before the attempt completes.

#### Scenario: Session binding races the first input checkpoint
- **WHEN** an input queued before session creation is dequeued during cwd-to-session draft binding and its prompt RPC has not been sent
- **THEN** the current input identity and exact snapshot survive the binding; older draft restoration cannot replace them, and sending remains conditional on their successful local checkpoint.

### Requirement: Independent notifications bypass retractable candidate buffering

The leader SHALL retain only attempt-owned provisional notifications in its mixed-client retractable candidate buffer. Untagged independent ACP and Grow notifications SHALL continue through the normal live route to observers that cannot retract provisional output, even while a candidate is active. A discarded candidate SHALL remain hidden from those observers; an accepted candidate SHALL be delivered after admission. Durable replay SHALL retain its canonical ordering.

#### Scenario: Independent update during an active candidate

- **WHEN** an untagged independent ACP or Grow notification arrives between provisional candidate fragments
- **THEN** a non-retracting observer receives that independent notification live, while the candidate remains withheld until its terminal boundary.

#### Scenario: Candidate is discarded after independent update

- **WHEN** an independent notification has been delivered during a candidate that is later discarded
- **THEN** the independent notification remains visible exactly once and no candidate fragment is delivered to a non-retracting observer.

### Requirement: Leader candidate retention has a finite spool budget

The leader SHALL retain retractable candidate payloads for non-retracting observers in one transient spool per session. The spool SHALL keep no more than 8 MiB in its in-process buffer before spilling to an unlinked temporary file, and SHALL accept no more than 512 MiB of length-prefixed serialized payloads or 1,000,000 records for one candidate. An accepted candidate SHALL be forwarded in order without materializing the full spool again. A discarded or superseded candidate SHALL release the spool without delivery. A spool budget or I/O failure SHALL discard that candidate's transient spool while preserving subscriptions and independent notification delivery. If the candidate is Accepted, the leader SHALL request an in-place full canonical reload for non-retracting observers after any in-flight load; Grow Pager SHALL perform that reload for its attached root, including when the failed candidate belongs to a child session. If Discarded, the leader SHALL NOT request resync. No unaccepted candidate payload SHALL reach those observers.

#### Scenario: Long candidate crosses memory threshold

- **WHEN** a retractable candidate's serialized records exceed 8 MiB but remain below the disk and record limits
- **THEN** the leader spills them to a temporary file and delivers them in original order only after Accepted.

#### Scenario: Candidate is discarded after spill

- **WHEN** an attempt is discarded after its provisional records have spilled
- **THEN** the spool is released and a non-retracting observer receives none of those records.

#### Scenario: Candidate exceeds spool budget

- **WHEN** a candidate record exceeds the byte or count ceiling before Accepted
- **THEN** the leader releases its spool, keeps its clients and session ownership, and withholds all provisional records from non-retracting observers.

#### Scenario: Failed candidate is accepted or discarded

- **WHEN** a failed candidate reaches Accepted, including after a spool read fails mid-flush
- **THEN** the leader signals each affected non-retracting observer after any in-flight load; Grow Pager reloads canonical history in place, replacing any partial presentation.
- **WHEN** a failed candidate reaches Discarded
- **THEN** those observers receive no candidate record and require no resync.

#### Scenario: Observer attaches after failure

- **WHEN** an observer loads the session after the failed candidate has reached a terminal boundary
- **THEN** its normal durable load supplies accepted history without transient backfill.

### Requirement: Subagent model labels show effective reasoning effort

Pager SHALL display a known effective child effort immediately after its model as `model (effort)` in both the Tasks pane row and the opened subagent title. It SHALL omit the suffix when no effort is known and SHALL update both surfaces when the child's authoritative model or effort changes.

#### Scenario: Open a running child

- **WHEN** a child with model `bigmodel/glm-5.3` and effort `max` appears in Tasks and its detail view is opened
- **THEN** both model labels include `bigmodel/glm-5.3 (max)` without adding a separate column.

#### Scenario: Child changes effort

- **WHEN** an authoritative child model change selects a new effort
- **THEN** the parent Tasks row and opened title display the new model and effort.

#### Scenario: Child has no known effort

- **WHEN** a child spawn has no effective reasoning effort
- **THEN** both labels show its model without empty parentheses.

### Requirement: Prompt model label optionally includes provider

Pager SHALL offer a persistent Settings choice between a compact `model (effort)` prompt footer label and the canonical `provider/model (effort)` label. Compact SHALL be the default. The choice SHALL apply to active session, child and Dashboard composers on the next render without changing the selected model or effort. The effort suffix SHALL appear only when an effective effort exists. The focused Settings Bool row SHALL accept Enter, Space and a value click to change this choice.

#### Scenario: Compact default

- **WHEN** the provider preference is unset or disabled and the active route is `bigmodel/glm-5.3` with display name `GLM-5.3` and effort `max`
- **THEN** the prompt footer displays `GLM-5.3 (max)`.

#### Scenario: Show provider

- **WHEN** the user enables the preference in Settings for that route
- **THEN** the prompt footer displays `bigmodel/glm-5.3 (max)` on the next render and future launches retain the choice.

#### Scenario: Settings row toggles the preference

- **WHEN** the user focuses “Show model provider” and presses Enter or Space, or clicks its value
- **THEN** Pager switches the displayed value between On and Off and applies the resulting prompt footer choice on the next render.

#### Scenario: Dashboard and child composer

- **WHEN** a Dashboard selection or opened child has its own model and effort
- **THEN** its prompt footer applies the same preference to that view's selected route and effective effort.

#### Scenario: Persistence fails

- **WHEN** writing the preference fails after a live Settings change
- **THEN** Pager restores the prior display choice and reports the setting failure through its existing path.

### Requirement: Permission reset failure is visible without becoming model context

Shell 收到权限 Reset 通知后，若持久化失败 SHALL 发布 UI-only 错误提示，说明当前进程已撤销但重启后的权限文件状态未确认；该提示 SHALL 不进入 assistant/provider 对话内容。成功时不得发出失败提示。

#### Scenario: Reset notification encounters a write error
- **WHEN** 用户触发的权限 Reset 在根权限文件写入时失败
- **THEN** 客户端看到错误提示，Shell 不记录成功的 Reset 完成消息，模型上下文不包含此提示。

### Requirement: Accepted Ask answers show submitted freeform text

Pager SHALL render non-empty freeform notes from an accepted `ask_user_question` result in its expanded Ask answer row. When the answer is only the `Other` placeholder, the row SHALL show the submitted text in its place. When a selected option also has freeform notes, the row SHALL show both the option and submitted text. Answers without freeform notes SHALL continue to show their selected labels. This display projection SHALL NOT change the model-facing tool result or the persisted result text.

#### Scenario: Freeform-only answer

- **WHEN** the user submits an accepted answer using only the freeform field
- **THEN** the expanded Ask row shows the entered text as the answer, without `Other` or a stray quote.

#### Scenario: Selected option with additional text

- **WHEN** the user submits an accepted option and non-empty freeform notes
- **THEN** the expanded Ask row shows both the selected label and the entered text.

#### Scenario: Selected option without freeform text

- **WHEN** the user submits an accepted option without notes
- **THEN** the expanded Ask row shows the selected label as before.

### Requirement: CLI export writes a session transcript directory tree

`grow export <session-id> [output-dir]` SHALL 导出指定 session 与其已持久直接委派后代的 Markdown 目录树。默认输出根 SHALL 是调用 cwd 下以完整 canonical session ID 命名的目录；显式 output-dir SHALL 直接作为输出根，展开 `~` 后按调用 cwd 解析相对路径。每个节点 SHALL 写 `transcript.md`，直接 child SHALL 位于该节点的 `subagents/<child-session-id>/`，递归保持实际委派关系。CLI SHALL 不再提供 transcript stdout 或 `--clipboard` / `-c` 模式。

#### Scenario: Default export includes nested delegates
- **WHEN** 指定 session 有 child 和 grandchild，各自有独立对话
- **THEN** 当前目录产生 `<session-id>/transcript.md`、`subagents/<child-id>/transcript.md` 和其下的 `subagents/<grandchild-id>/transcript.md`，每份正文来自各自 session。

#### Scenario: Explicit destination differs from session cwd
- **WHEN** 指定相对或绝对 output-dir，session cwd 与命令 cwd 不同
- **THEN** 只按 output-dir 规则选择根目录，不使用 session cwd，也不在显式根下额外追加 session ID。

#### Scenario: Clipboard flag is supplied
- **WHEN** 调用 CLI export 带 `--clipboard` 或 `-c`
- **THEN** 参数解析拒绝该选项，不进行导出或剪贴板操作。

#### Scenario: Empty valid session
- **WHEN** 一个有效节点没有可见正文
- **THEN** 它仍具有带 session 身份和无已记录正文说明的 transcript，不从树中静默消失。

证据与实施入口：`crates/codegen/pager/src/export_cmd.rs::ExportArgs/run`、`crates/codegen/pager/src/app/cli.rs::Command::Export`。

### Requirement: Transcript hierarchy follows verified direct delegation

导出 SHALL 从 durable spawn/seed 事实验证 child identity、lifecycle owner 和直接委派者，并以直接委派者组织目录。Summary parent、展示缓存或目录扫描 SHALL NOT 单独作为委派 authority。每个包含节点 SHALL 唯一且具有可验证的父链；现有 terminal result reference SHALL 经过对应链接校验。请求某个 child 为根时 SHALL 只导出该 child 的委派子树；fork 祖先、resume 来源、兄弟 session 和 Sideband SHALL NOT 被当作后代。

#### Scenario: Nested lifecycle is stored in the root ledger
- **WHEN** child 和 grandchild 的 spawn 都由 root Timeline 持有，但 grandchild 的直接安全父身份指向 child
- **THEN** grandchild 文档位于 child 目录下，不被扁平放在 root 下，spawn/seed 的 lifecycle owner 链仍按真实来源校验。

#### Scenario: A subagent is the requested export root
- **WHEN** 请求导出一个 subagent，其后代的 lifecycle 记录位于更高层 owner
- **THEN** 读取必要 owner 索引后只导出请求根及其直接委派后代，不输出 owner、兄弟或源会话的 transcript。

#### Scenario: Fork or resume provenance exists
- **WHEN** session 带有 fork parent 或 resumed_from
- **THEN** 它们保持来源语义，不被转化为新的目录父子边或导致祖先历史重复遍历。

#### Scenario: Required child data is missing or conflicting
- **WHEN** 一个选中 child 缺少必要 ledger、seed/result link 不匹配、出现循环或多父身份
- **THEN** 整次导出明确失败并定位相关 session，不返回遗漏 child 的成功结果，也不执行修复或恢复。

#### Scenario: A parent transcript was rewound
- **WHEN** 父 session 当前对话分支回退，但仍有已持久的委派 spawn/seed
- **THEN** 委派目录清单保留该事实，每个节点的正文分别遵循自身当前分支，不复活被 rewind 排除的正文。

证据与实施入口：`chat-state/src/timeline.rs::SubagentSpawnEvent/Timeline::validate_subagent_seed_link/validate_subagent_result_link`、`shell/src/agent/subagent/mod.rs::SubagentCtx`、`shell/src/session/trajectory.rs::refresh_tree_from_directory`；路径均相对 `crates/codegen/`。

### Requirement: Full transcript export preserves recoverable conversation presentation

完整会话树导出 SHALL 使用与会话界面一致的用户可见内容选择、正文与状态语义，覆盖可恢复的 ACP 和 Grow 会话展示，包括 thinking、工具结果和子 agent 生命周期。它 SHALL 保留现有隐藏用户回显、显示文本、response admission、rewind、去重和 Hook observational 规则，不把模型 Surface、原始 provider 请求或 trajectory 调试行作为用户消息。每份文档 SHALL 包含身份及直接子文档的相对链接；child 正文 SHALL 保存在 child 文档中。

#### Scenario: Display text differs from model input
- **WHEN** 用户消息携带 display text、skill 包装或 hideFromScrollback 标志
- **THEN** transcript 采用相同展示选择，不泄漏包装后的内部输入或伪造用户消息。

#### Scenario: Conversation contains reasoning and tool details
- **WHEN** 会话包含可见 thinking、工具参数展示、结果、错误或已有截断标记
- **THEN** Markdown 保留相应正文和状态，不再仅输出工具一行摘要或无条件省略 thinking。

#### Scenario: Conversation contains Grow presentation
- **WHEN** 已保存或可从事实重建子 agent、通信、Hook、压缩、后台任务、Goal 或 Workflow 会话展示
- **THEN** 导出保留相应用户展示，父级生命周期不代替完整 child transcript，历史 Hook 不重新执行。

#### Scenario: Response cache is incomplete or stale
- **WHEN** canonical response 需要从 Timeline 派生历史，或存在 discarded/quarantined/rewound candidate
- **THEN** 使用与 resume 相同的 projector 重建去重历史，不复活排除内容、不猜测无法证明的响应位置。

#### Scenario: Optional display material is unavailable
- **WHEN** 已记录的附件引用或截断结果缺少可选展示材料
- **THEN** 保留可得引用及明确 unavailable/truncated 说明，不把当前工作区文件或重新执行结果充当历史正文；必要 authority 损坏仍失败。

#### Scenario: Existing interactive export is used
- **WHEN** 用户调用 TUI `/export` 或既有 `/transcript`
- **THEN** 继续输出当前活动 root/child 视图的单份完整 transcript，保留紧凑展示、路径和剪贴板语义，不自动升级成目录树或仅导出视窗可见的一页。

证据与实施入口：`pager/src/acp/tracker.rs`、`pager/src/scrollback/export.rs`、`pager/src/scrollback/block.rs`、`pager/src/app/acp_handler/`、`pager/src/app/root/dispatch/transcript.rs`；路径均相对 `crates/codegen/`。

### Requirement: Transcript tree export is bounded and observational

会话树导出 SHALL 固定每个必要来源的已提交读取边界，复用身份绑定的只读存储能力，不取得 writer lease、不修复 Summary/Timeline、不开启执行 session。读取 SHALL 有全树节点、深度、事件及实际源字节预算，输出 SHALL 有总字节预算；超限、不可验证来源和必要材料缺失 SHALL 明确失败。跨活跃 ledger 的读取 SHALL NOT 被宣称为同一时刻的全局原子快照。

#### Scenario: Export while a writer exists
- **WHEN** 源 session 有活跃 writer 且选定来源可以完整校验
- **THEN** 导出只消费已固定边界内的记录，不争抢 writer、不追随后续追加，源文件内容不因导出改变。

#### Scenario: Captured references are not yet complete
- **WHEN** 固定读取边界下某个必要跨 ledger 前件不可用
- **THEN** 导出报告不完整来源并允许之后重试，不把它解释为无子 agent 或空对话。

#### Scenario: Source or output exceeds its budget
- **WHEN** 节点、深度、记录、实际读取字节或生成 Markdown 达到限制
- **THEN** 操作停止并报告超限，不静默截掉剩余 agent 后返回成功。

证据与实施入口：`shell/src/session/storage/jsonl/mod.rs::open_session_by_id_shared_read`、`shell/src/session/storage/mod.rs::reconcile_raw_replay_lines` 与本 change design 的预算；路径均相对 `crates/codegen/`。

### Requirement: Transcript directory publication never overwrites an existing target

CLI 导出 SHALL 在私有同级临时目录中完成所有 transcript 的生成与写入，再以不覆盖的目录发布提交到最终路径。任何已有目标 SHALL 被拒绝，包括普通文件、空目录、非空目录及符号链接。提交前失败 SHALL 保持已有目标不变并清理本次临时输出；成功反馈 SHALL 晚于完整目录提交。

#### Scenario: Export succeeds
- **WHEN** 所有必要节点和文件均准备成功且最终路径不存在
- **THEN** 一次发布完整目录树，再报告路径与 agent 数量。

#### Scenario: Destination already exists or appears during publication
- **WHEN** 最终路径预先存在，或在准备和发布之间被其他操作创建
- **THEN** 导出失败，已有路径不被覆盖或合并，哪怕它是空目录。

#### Scenario: Child rendering or writing fails
- **WHEN** 某个后代已经写入临时目录后发生读取、投影或写入失败
- **THEN** 清理本次临时目录，不留下表示完整导出的最终路径，不报告成功。

证据与实施入口：`pager/src/export_cmd.rs`；参考 `shell/src/session/storage/mod.rs::ContainedDirectory::publish_child_no_replace` 和 `pager/src/local_drafts.rs::rename_no_replace` 的原语，不复用草稿业务；路径均相对 `crates/codegen/`。

### Requirement: Trajectory downloads the same transcript tree

trajectory SHALL 为页面绑定的 session 提供完整对话导出下载，内容是与 CLI 相同布局和正文规则的 `<session-id>.tar.gz`，归档内有 `<session-id>/` 顶层目录。导出 SHALL 忽略调试器的行过滤和当前分页范围，沿用 loopback、随机 token 与 Host 校验，不接受任意服务器文件输出路径。下载 SHALL 有界并持有临时产物的明确释放责任。

#### Scenario: Download from a filtered trajectory page
- **WHEN** 页面带 search/layer/visibility 等筛选，用户选择导出对话
- **THEN** 下载绑定 session 的完整会话树，而不是当前已加载或筛选出的调试行。

#### Scenario: Compare CLI and browser output
- **WHEN** 两个入口消费相同的固定来源快照
- **THEN** 解包后的相对路径和 Markdown 内容与 CLI 输出一致，压缩包元数据不影响比较。

#### Scenario: Concurrent request or disconnected download
- **WHEN** 一个导出仍在执行，或下载客户端断开
- **THEN** server 不无限堆积任务；并发请求得到明确 busy 反馈，当前产物在 owner 结束后清理，不写入源 session。

证据与实施入口：`shell/src/session/trajectory.rs::serve/trajectory_router`、`shell/src/session/trajectory.html`、`pager/src/trajectory_cmd.rs`；路径均相对 `crates/codegen/`。回调由 Pager 组合，Shell 不反向依赖 Pager。

### Requirement: CLI replay runs an isolated observational TUI

`grow replay <session-id> [--speed <value>]` SHALL 以指定 session 的固定历史快照启动只读 TUI，默认 speed 为 1。它 SHALL 复用会话展示组件、没有会话输入框（主动搜索可使用本地搜索编辑器），并且不创建执行 session、连接执行 ACP、调用 provider、运行工具/Hook、恢复 scheduler/workflow 或修改源 session/工作区。必要历史不存在或校验失败 SHALL 明确报错，不进入真实 resume 作为回退。

#### Scenario: Start replay without model configuration
- **WHEN** 历史来源有效，但模型配置无效或没有认证
- **THEN** replay 仍可展示历史，不初始化 provider 或要求修复模型配置。

#### Scenario: Historical execution and interaction appear
- **WHEN** 历史包含工具、Hook、Ask、权限请求或子任务生命周期
- **THEN** 只呈现已记录内容和状态，不重新执行、不发应答、不产生当前权限/任务操作。

#### Scenario: Source cannot be validated
- **WHEN** 指定 session 缺失，或必要 authority/引用损坏
- **THEN** replay 报告来源错误，不新建会话、不恢复执行、不展示无提示的部分成功历史。

#### Scenario: Quit or cancel key is pressed
- **WHEN** 用户在根页面且无局部搜索/选区/详情/帮助时按 q 或 Esc，或在任意播放视图于一秒内连续两次按 Ctrl-D
- **THEN** 只退出播放器并恢复终端，不发送 session cancel 或修改被查看 session；查询编辑中的 q 是字符，Esc 先退出编辑；非编辑搜索结果/纯选区、详情/帮助和子页的 Esc/q 按层级返回。

证据与实施入口：`cli/src/main.rs`、`pager/src/app/cli.rs`、`pager/src/replay_cmd.rs`；复用前序 `export-session-transcript-tree` reader。路径均相对 `crates/codegen/`。

### Requirement: Replay speed and pause use a single virtual clock

播放 SHALL 以单调虚拟时钟调度历史，speed SHALL 是有限且大于零的数值。调速 SHALL 保持当前播放位置连续，暂停 SHALL 冻结自动事件交付、文本揭示和历史业务耗时；只有用户明确选择下一记录时才允许推进，且推进后仍保持暂停。事件顺序 SHALL 按已验证逻辑顺序保持，不以墙钟或 eventId 全量重排；高倍速可以合并绘制，但 SHALL NOT 丢弃语义事件。

#### Scenario: Replay at four times speed
- **WHEN** 两个有可靠间隔的事件相差 8 秒，所在区间没有 IDLE 压缩，播放 speed 为 4 且没有暂停
- **THEN** 播放调度间隔为 2 秒，不因渲染耗时累计漂移；事件内容与顺序不变。

#### Scenario: Pause and resume mid-message
- **WHEN** 用户在文本揭示中暂停，然后恢复
- **THEN** 暂停期间文字、事件游标和历史 elapsed 保持，恢复从原位置继续，不跳过或重复正文。

#### Scenario: Change speed while playing or paused
- **WHEN** 用户修改当前 speed
- **THEN** 当前虚拟位置不跳变，后续间隔按新速度计算；暂停时仍保持暂停。

#### Scenario: Invalid speed
- **WHEN** speed 为零、负值、NaN、无穷或不能安全换算的数值
- **THEN** 在终端接管前报告参数错误，不启动播放。

#### Scenario: Timestamps regress or event counters restart
- **WHEN** 历史墙钟倒退、时间精度导致同值，或 resume 后事件 counter 重新起算
- **THEN** 播放保持已验证的事件顺序，等待时间非负，不把旧记录重排为新的因果顺序。

证据与实施入口：`pager/src/motion.rs::FrameStamp`、`pager/src/acp/meta.rs::NotificationMeta`、`pager/src/replay_cmd.rs::PlaybackClock/Player`。路径均相对 `crates/codegen/`。

### Requirement: Simulated streaming never becomes historical evidence

Replay SHALL 对 assistant 和可见 thinking 提供渐进文本展示，优先使用确切关联的历史时间区间；没有可靠区间时 SHALL 使用确定性的估算并明确标注模拟流式。文本揭示 SHALL 保持 Unicode grapheme 完整及同一消息身份，结束后正文逐字等于 canonical 内容。模拟分片 SHALL 只存在于播放器内存，不写回历史、不参与 sampling admission、不生成原本不存在的工具执行输出。

#### Scenario: Only a complete assistant response was persisted
- **WHEN** 没有可恢复的原始 delta 序列，但存在已接纳的完整回复
- **THEN** 播放器可以分段揭示该回复并标明模拟，最后得到恰好一份完整消息，不声称这是原始 token 到达节奏。

#### Scenario: Unicode and Markdown cross chunk boundaries
- **WHEN** 正文含中文、组合字符、emoji 或 Markdown fence
- **THEN** 揭示不切坏 grapheme，最终文本与原始 Markdown 一致，不产生重复前缀或替换字符。

#### Scenario: Independent event arrives during text reveal
- **WHEN** 文本仍在揭示而独立 Grow/工具展示事件到期
- **THEN** 独立事件可按原逻辑位置应用，后续揭示仍归属于原消息；依赖边界到来时必要正文收束，不为动画重排事实。

#### Scenario: History contains a discarded candidate
- **WHEN** 早期 attempt 被 discarded/quarantined 或回复被 rewind 排除
- **THEN** 该正文不因模拟流式而出现，只有同一只读 reconciliation 允许的内容进入播放。

#### Scenario: Tool history contains only the final result
- **WHEN** 工具结果没有逐段输出事实
- **THEN** 展示保存的结果，不模拟不存在的命令输出、重试或工具执行。

证据与实施入口：`shell/src/session/response_projection.rs::project_admitted_response/plan_response_projections`、`shell/src/session/storage/mod.rs::projection_envelope`、Pager 只读展示投影。路径均相对 `crates/codegen/`。

### Requirement: Replay preserves historical time provenance

播放时间 SHALL 来自与事件明确关联的原通知时间、原写盘时间或 Timeline 事实时间；读取期间合成 projection 的当前时刻 SHALL NOT 被当作历史时间。无法证明时间时 SHALL 标为估算。历史来源轴与播放轴 SHALL 分离；已确认长 IDLE 按下述固定区间规则压缩并提示，倍速作用于播放轴，不改写原始时间或业务 duration。

#### Scenario: Missing response projection is synthesized now
- **WHEN** reader 在本次读取时从 Timeline 重建 response projection
- **THEN** 播放使用其原始 anchor/admission 时间依据或估算，不在历史中插入从原会话到当前时间的巨大空白。

#### Scenario: All source timing is absent
- **WHEN** 合法的展示序列没有可靠时间信息
- **THEN** 按确定性估算轴播放并明确显示估算，不用文件修改时间或当前时间伪装原始节奏。

#### Scenario: History contains a long real pause
- **WHEN** 可靠来源记录严格超过 30 秒且全树没有执行/未知活动保护的 IDLE 区间
- **THEN** 默认压缩为 1 秒播放时间并在面板显示原长度和 IDLE 提示；再按指定 speed 缩放，暂停/退出保持响应。

证据与实施入口：`shell/src/session/storage/mod.rs::SessionUpdateEnvelope/projection_envelope`、`chat-state/src/timeline.rs::TimelineEvent`、`pager/src/acp/meta.rs`。路径均相对 `crates/codegen/`。

### Requirement: Replay remains browsable and ends without resuming work

Replay SHALL 支持暂停/继续、调速、滚动、选择/折叠和退出，展示播放状态/倍速/进度；没有发送、执行、恢复或授权控件。用户离开底部阅读时 SHALL 保留视窗。播放结束 SHALL 停留在最终页面供阅读；业务事实未结束的节点 SHALL 保留截至快照的未完成/未知状态，不合成成功或继续等待真实执行。

#### Scenario: User scrolls upward during playback
- **WHEN** 用户离开底部浏览已有正文
- **THEN** 后续事件不抢回视窗，回到底部后恢复跟随。

#### Scenario: Snapshot ends during a running tool
- **WHEN** 源截点没有该工具或 turn 的终态
- **THEN** 播放器正常进入 Finished，业务行标明截至快照未完成，不伪造 Completed，也不调用任务查询或等待其真实结束。

#### Scenario: Replay finishes
- **WHEN** 全部快照事件与剩余文本揭示完成
- **THEN** 停在可滚动阅读的最终页面，直到用户退出，不跳转普通交互会话或出现输入框。

#### Scenario: User tries a historical action
- **WHEN** 按 Enter、粘贴文本、slash、权限批准或工具重试快捷键
- **THEN** 不提交任何执行请求；只有明确允许的本地浏览操作可以改变展示。

证据与实施入口：`pager/src/scrollback/scrollback_pane.rs`、`pager/src/replay_cmd.rs` 的只读 keymap/终端页面；禁止使用 `pager/src/app/acp_handler/permissions.rs` 的 live 响应路径。路径均相对 `crates/codegen/`。

### Requirement: Completed replay matches the exported session transcript

在同一来源快照上，播放结束的指定 session 用户展示 SHALL 与完整树导出中该节点 transcript 的语义内容一致，忽略目录导航索引、主题、折叠、视窗、播放控制栏和仅属于播放器的跳过提示。speed、暂停、IDLE 压缩、显式下一记录、绘制合并 SHALL NOT 改变最终消息、工具状态或 Grow 展示。来源读取与播放处理 SHALL 有界，不预建每字符事件队列或随分片无限复制累计正文。

#### Scenario: Compare different playback schedules
- **WHEN** 同一来源以 1 倍、4 倍及多次暂停/调速播放完成
- **THEN** 三者的归一化展示与该节点完整 Markdown 的内容/状态一致。

#### Scenario: Replay a child session
- **WHEN** 指定一个 child session ID
- **THEN** 播放该 child 的 transcript，与导出树中对应节点一致，不混入其兄弟正文或重新启动 child。

#### Scenario: Large transcript and slow terminal
- **WHEN** 大正文、高倍速和慢绘制同时出现
- **THEN** 可以合并到期绘制，所有语义事件仍恰好应用，退出/暂停保持有界响应，源预算超限时明确失败。

证据与实施入口：前序 `export-session-transcript-tree` 的完整投影/reader、`pager/src/acp/tracker.rs`、`pager/src/scrollback/state/` 及新增 replay 测试。路径均相对 `crates/codegen/`。

#### Scenario: Complete the navigable captured tree
- **WHEN** 父节点和最终有效 transcript 中可导航的全部后代播放完成
- **THEN** 每个节点分别与同一快照导出一致；切页不混合正文，被 rewind 排除的不可达分支不延长完成条件。

### Requirement: Offline transcripts preserve interrupted turn ownership

Export 和 replay SHALL 使用同一离线展示投影，按已记录 prompt identity 处理 turn 边界。取消、失败及其他非正常 stop reason SHALL 可见；未记录原因时不得猜测。Turn terminal 或后续用户输入 SHALL NOT 充当任何 pending 工具的成功结果；无工具 terminal 的行 SHALL 保持截至快照未完成，晚到真实工具 terminal SHALL 更新原行。

#### Scenario: User cancels and continues
- **WHEN** 一个 turn 在正文或工具途中取消，随后用户发起下一 turn
- **THEN** 显示已允许的历史正文、取消事实与新输入；两 turn 的消息分开，未闭合工具不被标为成功。

#### Scenario: Earlier terminal arrives during another turn
- **WHEN** 前一 prompt 的 terminal 到达时已有不同 prompt 的正文
- **THEN** terminal 只描述所属 prompt，不收束或拆分当前 prompt 的消息。

#### Scenario: Background work finishes after a turn
- **WHEN** TaskBackgrounded 后跨 turn 出现 TaskCompleted
- **THEN** 保留一条 started 和一条对应 terminal 展示，不将 started 改写成第二条 terminal。

#### Scenario: Persisted user echo is repeated during its response
- **WHEN** 同一 message identity 的用户 echo 在正文中重复到达
- **THEN** 不重复用户行，也不切开所属回复。

#### Scenario: Passive history requires an existing fact projection
- **WHEN** 已校验 Timeline 包含缺失展示的 completed Hook、direct child lifecycle 或 parent/agent reply receipt，或者已保存的 UiNotice 包含通信 receipt 正文
- **THEN** 复用相应纯展示转换保留事实和稳定身份，不运行 handler；补回事实缺乏原始展示时间时明确使用估计顺序。

#### Scenario: A retained message receipt has no readable body
- **WHEN** receipt 的 immutable 正文 artifact 已缺失或校验不通过
- **THEN** 与 live reconnect 相同，保留 receipt identity 和 Message unavailable 提示，不重投递消息、不虚构正文。

### Requirement: Offline snapshot frontiers survive normal append

Transcript reader SHALL 在解析前固定必要 ledger 的文件身份和长度，目录树发现与正文消费 SHALL 复用该捕获。预算 SHALL 在物化前约束 ledger 字节并累计必要引用与记录。正常追加 SHALL 不延长读取；捕获范围中的完整损坏行、截断或身份冲突 SHALL 明确失败。

#### Scenario: Writer appends after capture
- **WHEN** writer 在捕获后补齐半行或追加新的消息、turn terminal 或 child spawn
- **THEN** 该次输出仅消费已捕获的完整行，之后的记录不进入正文或目录树，也不因单纯追加失败。

#### Scenario: Committed prefix is invalid
- **WHEN** 捕获前缀含完整坏行、外部 session 身份或读取中发生截断
- **THEN** reader 返回定位明确的错误，不导出空成功或混入其他 session。

#### Scenario: Canonical response replaces a preview anchor
- **WHEN** 已准入响应取代同 sampling attempt 的展示锚点
- **THEN** 保留锚点记录的 prompt identity 和原始时间，不以本次读取时间代替；未准入 attempt 的正文不进入历史。

### Requirement: Replay semantic boundaries take precedence over simulated text

到期的依赖事件 SHALL 收束此前模拟正文并立即按既有逻辑顺序交付；模拟动画 SHALL NOT 推迟用户打断、下一输入或工具边界。暂停 SHALL 同时冻结自动事件交付与模拟正文，用户明确下一记录除外。终端粘贴 SHALL 被视为整体输入；只有主动搜索编辑器可以消费为查询，其他场景忽略，不触发播放器快捷键或会话提交。

#### Scenario: Cancellation arrives during reveal
- **WHEN** 文本仍在模拟揭示，而取消 terminal 或新用户输入已到期
- **THEN** 先收束已记录正文，再在本 tick 交付到期边界；下一消息不继承前一 reveal。

#### Scenario: Paste contains playback keys
- **WHEN** 粘贴的正文含 q、空格、加减号或 slash command
- **THEN** 不退出、不调速、不暂停、不执行命令；主动搜索只将其作为查询，其他场景忽略；独立键盘快捷键仍可浏览或退出。

### Requirement: Offline Behavior and Goal projections remain observational

Export 与 replay SHALL 展示已记录的 Behavior identity、Plan phase 与控制 terminal。模式选择、Goal state、foreground turn、Workflow Run SHALL 保持独立归属；展示 SHALL NOT 发起选择、确认、审批、自动续跑或终止工作。

#### Scenario: Goal changes during a foreground turn
- **WHEN** 一个 prompt 正文期间记录 Goal 设置、暂停或退出模式，随后旧 turn terminal 和新用户/自动续轮到达
- **THEN** 模式/Goal 更新保留原 prompt 正文归属，新 turn 按自己的 identity 展示，不从旧 turn cancelled 推导 Goal 停止，也不生成 continuation。

#### Scenario: Goal is cleared or replaced
- **WHEN** 空 ID 的 cleared 更新撤销当前 Goal，或者新 Goal 替换旧 Goal
- **THEN** 旧 Goal 不再作为当前展示，后续旧 ID 更新不将其复活；未 clear 的 paused Goal 可按已记录 active 更新重启。

#### Scenario: Goal stops and late usage arrives
- **WHEN** 已记录 paused、blocked、budget_limited 或 complete Goal，随后出现该状态的用量更新
- **THEN** 展示记录的停止状态与预算/用量，不把 TurnCompleted 或用量变化解释为 active；没有预算保持无预算。

#### Scenario: Plan selection needs confirmation or is rejected
- **WHEN** 历史 CurrentModeUpdate 保持原模式并携带 confirmation/rejection，或存在相应控制 terminal
- **THEN** 展示原模式及已有说明，不提前切到请求目标、不弹出可提交的审批。

#### Scenario: Workflow update is stale or Behavior has changed
- **WHEN** 更旧或重复 revision 在较新 Run 投影后到达，或用户已离开 Workflow Behavior
- **THEN** 旧投影不回退 Run，模式变化不自行结束 Run；cleared 不产生第二条活动 Run。

### Requirement: Offline Control snapshots use captured authority

来源 reader SHALL 校验捕获 Timeline 中的 Control snapshot，并在必要的只读末尾投影保留最新 Behavior/Goal 状态。该 snapshot SHALL 明确表示截点状态，未知中间事件顺序 SHALL 保持估计，不用当前机器时间伪造历史。

#### Scenario: Display cache omits the last Goal transition
- **WHEN** 捕获 Timeline 已提交退出/clear Goal，且其前一历史状态为 active
- **THEN** 结尾 snapshot 恢复已提交模式/Goal 截点，既有历史正文顺序不被猜测重排，来源文件不变。

#### Scenario: Control is invalid
- **WHEN** Control revision、architecture 或 Behavior/Goal ownership 不合法
- **THEN** 离线读取明确失败，不静默展示冲突控制状态。

### Requirement: TUI frame corners remain within their owned rows

Pager SHALL render a selected or hovered scrollback frame without placing its corner glyphs on the content row of an adjacent scrollback entry. A corner MAY use the spacer row outside the framed entry when one exists; if adjacent entries are densely packed, the corner SHALL use the framed entry's edge row. Viewport-clipped edges SHALL retain a continuation border instead of a corner.

For a one-row selection with dense neighbors on both sides, Pager SHALL use a single-row junction mark rather than overwrite a neighbor or arbitrarily drop one edge of the selection.

#### Scenario: Selected collapsed tool between dense groups

- **WHEN** a selected tool entry or selected group has no spacer before or after an adjacent collapsed tool group
- **THEN** its top and bottom selection corners stay on its own edge rows, and neither neighboring group header receives a selection corner.

#### Scenario: Hovered collapsed tool between dense groups

- **WHEN** a hovered tool entry or group has no spacer before or after an adjacent collapsed tool group
- **THEN** its hover frame stays within its own edge rows, and neither neighboring group header receives a hover corner.

#### Scenario: Selected entry has spacer rows

- **WHEN** the selected entry has a free row before and after it
- **THEN** its corners use those spacer rows as before.

#### Scenario: One-row selection between dense neighbors

- **WHEN** the selected entry occupies one row and neither adjacent entry leaves a spacer
- **THEN** its selection marks remain on that row, with neither neighbor row repainted.

#### Scenario: Selected entry crosses the viewport edge

- **WHEN** the selected entry is clipped at the top or bottom of the scrollback viewport
- **THEN** the clipped side shows its continuation border and no corner outside or inside the clipped edge.

#### Scenario: Focused side pane touches another pane

- **WHEN** a focused side pane has no separator row before or after an adjacent pane
- **THEN** its corresponding frame corners stay on the focused pane's edge row and do not repaint the adjacent pane.

#### Scenario: One-row focused pane retains its close control

- **WHEN** a focused side pane occupies one row and both frame corners must be inset
- **THEN** its close control remains visible and aligned with its hit area.

#### Scenario: Sticky header starts at the scrollback top edge

- **WHEN** a selected sticky prompt header begins on the scrollback area's first row
- **THEN** its top frame corners stay within that area rather than repainting the preceding pane.

#### Scenario: Scrollback frame touches its viewport boundary

- **WHEN** a selected or hovered scrollback entry ends exactly at the scrollback area's top or bottom boundary without clipping its own content
- **THEN** its corresponding frame corner remains inside the scrollback area.

### Requirement: Replay supports ordinary read-only transcript inspection

Replay SHALL 复用普通会话被动浏览组件，支持鼠标与键盘选择、分组折叠、详情、搜索、正文/详情文本选择与复制。浏览 SHALL 仅使用已交付的投影，不访问未来正文、当前执行数据或未捕获外部文件。它 SHALL 不提供会话提交、修改历史、执行工具或批准交互的能力；历史外链、文件或图表 SHALL NOT 触发浏览器、editor、native opener、Mermaid 子进程或其他执行补全。仅用户明确复制时允许调用既有 clipboard backend，不允许历史内容提供待执行命令。

#### Scenario: Inspect a recorded tool or message
- **WHEN** 用户操作已显示内容的详情入口或选择后按 Enter/Ctrl-F
- **THEN** 打开相应查看器，可以搜索/选择/复制当前已交付内容；关闭回原阅读位置，不执行记录中的命令，也不提前展示 reveal 尚未交付的文本。

#### Scenario: Expand grouped rows
- **WHEN** 用户点击分组头或对选中组按 Enter，再查看已展开成员
- **THEN** 正确展开/折叠和打开成员详情；共享 entry 的组头不会误打开第一个成员。

#### Scenario: Select text while records arrive
- **WHEN** 用户拖选正文或详情文本，同时新记录到达、窗口调整或鼠标释放
- **THEN** 已有选区按稳定 entry 身份保持；拖动和失效热区不触发点击，复制失败有可见反馈。

#### Scenario: Local input owns its keys
- **WHEN** 用户在搜索或详情内输入字符、空格、q 或加减号
- **THEN** 优先遵循当前局部控件行为，不触发播放快捷键；F8 可控制播放，Ctrl-C 不退出；Ctrl-D 需要同键连续两次确认后只退出播放器。

#### Scenario: Close nested inspection
- **WHEN** 用户在搜索编辑/选区、详情/帮助或子 agent 页面按 Esc
- **THEN** 逐层退出查询编辑、结果/选区、详情/帮助、子页，根页面才退出；q 在查询编辑内是字符，在其他局部层按同样层级返回；返回保持阅读位置和播放状态。

#### Scenario: Late search result belongs to an old view
- **WHEN** 关闭搜索、修改查询或切换子页后旧后台结果到达
- **THEN** 旧 owner/generation 的结果不抢焦点或滚动位置，查询不包含未来队列。

#### Scenario: Historical auxiliary output is absent
- **WHEN** 记录中的后台任务输出、媒体或外部文件内容无法从已捕获历史获得
- **THEN** 显示可用表示或明确缺失说明，不连接当前任务、不启动命令或读取当前 workspace 文件冒充历史；点击历史链接/媒体不启动 browser/opener/renderer 进程。

### Requirement: Replay navigates a captured agent tree on one clock

Replay SHALL 一次验证和读取固定会话树，最终有效 transcript 中的可导航后代与选中根共用播放时钟，各自保存阅读状态。跨节点 SHALL 不运行 session、不重新捕获当前来源、不提前展示未来子任务。生命周期 owner 锚点与委派父子导航 SHALL 保持各自归属。

#### Scenario: Open a subagent during playback
- **WHEN** 对应子 agent 卡片已经交付，用户打开该节点或其已出现的后代
- **THEN** 展示截至当前已交付播放位置的过程；暂停/调速应用于整棵播放树，切页不重置时间，返回恢复阅读位置。

#### Scenario: Child time is missing or precedes spawn
- **WHEN** 子事件没有可靠时间，或其时间早于父入口
- **THEN** 依据已验证 owner spawn 作因果锚定，缺失则明确估算；不能使用点击时间，父卡片交付前不可导航到未来正文。

#### Scenario: Browse after completion
- **WHEN** 播放集合内各节点事件及 reveal 均已完成
- **THEN** 页面停留可浏览；历史未结束工具或 Goal 保持截点状态，不继续等待真实执行。

#### Scenario: Child source is invalid or unavailable
- **WHEN** 必须的子节点来源缺失、损坏、无法验证或超出来源预算
- **THEN** 接管终端前明确失败，不连接 live agent，不展示无提示的不完整树。

#### Scenario: Large tree is due at high speed
- **WHEN** 多节点同时有大量到期事件
- **THEN** 全树共享有界推进预算并避免单节点长期独占，输入保持响应；显示进度以已交付 frontier 为依据，不提前宣告完成。

### Requirement: Replay panel replaces live composer and status controls

Replay SHALL 保留普通会话的被动展示层次，在原 composer 槽位显示紧凑播放控制区。普通顶部历史状态、task/subagent 栏、正文与底部快捷键 SHALL 尽量复用相同组件，播放信息不得全部堆入底栏。只替换会话输入和执行动作；不提供配置、发送、停止历史任务、审批或续跑动作。

#### Scenario: Standard terminal
- **WHEN** 终端至少 100 列、24 行
- **THEN** 顶部显示当前节点和可证实的历史状态，task/subagent 列表沿用普通位置和样式；原 composer 区域显示紧凑 Replay 状态、控制、进度和历史时间，快捷键在独立底部栏只显示一次，正文占剩余空间。

#### Scenario: Narrow or short terminal
- **WHEN** 窗口缩小或含中文长标题
- **THEN** 按 cell 宽度和现有布局降级，优先保留正文、播放状态及帮助/退出；完整被省略信息在只读帮助可查，无越界或过期鼠标热区。

#### Scenario: Playback focus changes
- **WHEN** 用户打开详情、搜索、子页或播放进入 Paused/Finished
- **THEN** 快捷键与当前实际动作一致且只展示一次；无效动作禁用，状态不只靠颜色表达，详情不遮住播放控制。

#### Scenario: Reading away from the bottom
- **WHEN** 用户滚离底部或打开详情
- **THEN** 不隐式暂停也不抢回阅读位置；跟随提示或控件只改 viewport。

#### Scenario: Playback and historical state differ
- **WHEN** 播放器 Playing 而历史 Goal paused、已退出 Goal 模式或存在未完成工具
- **THEN** 历史状态继续用普通展示组件呈现，播放器状态只属于 Replay 控制区；两者不互相推导，不发起恢复/继续。

### Requirement: Replay displays recorded time in the local timezone

Replay SHALL 使用本机在记录瞬间的时区显示历史时间并标明 offset；无法获取时 SHALL 回退 UTC。时区只影响展示，不改变事件顺序/间隔。缺少可靠来源时间或非法时间 SHALL 显示估算/未知，不使用当前时间伪装。

#### Scenario: Local timezone is available
- **WHEN** 记录瞬间本机 offset 为 UTC+08:00
- **THEN** 显示对应本地日期及 offset，来源轴、播放轴、倍速不变。

#### Scenario: Local offset changes with historical daylight saving
- **WHEN** 历史跨越本机时区 DST 变化或重复小时
- **THEN** 每个瞬间使用相应 offset，绝对顺序和播放间隔保持不变。

#### Scenario: Local timezone is unavailable
- **WHEN** 无法解析记录瞬间的本机 offset
- **THEN** 对合法绝对时间显示 UTC 并明确标为 UTC；非法绝对时间显示未知，不猜测偏移或用 now 回填。

### Requirement: Replay compresses only supported idle and recovery gaps

Replay SHALL 基于捕获树的执行与等待事实分类区间，已确认 IDLE 严格超过 30 秒时压缩为固定 1 秒播放时间。该时间随后受 speed 控制。所有节点、已验证 sideband 与后台执行的已知或无法排除的活动 SHALL 阻止普通 IDLE 压缩；单纯没有输出、Goal paused 或 turn 结束 SHALL NOT 证明全树空闲。中断恢复空档可估算压缩，但 SHALL 与确认 IDLE 明确区分。

#### Scenario: Skip a confirmed long idle
- **WHEN** 可靠区间内全树无执行/未知活动保护且时长超过 30 秒
- **THEN** 按 1 秒播放时间跨过，并显示一行“跳过 xx IDLE 时间”及固定播放间隔；随后保留上次跳过说明，高倍速不让提示只闪一帧。

#### Scenario: Threshold and speed apply predictably
- **WHEN** IDLE 为 30 秒、30 秒加 1 毫秒，或对被压缩区间使用 0.5×/16×
- **THEN** 30 秒不压缩，超过阈值压缩；1 秒播放间隔分别对应 2 秒/62.5 毫秒实际调度间隔，不额外添加不可暂停的墙钟等待。

#### Scenario: Another agent remains active
- **WHEN** 当前页面无输出但子节点、sideband、后台任务或其他已知执行覆盖该区间
- **THEN** 对重叠部分不标为 IDLE，切换当前页面不改变分类。

#### Scenario: Permission wait cannot be proven
- **WHEN** 只有跨越长时间的普通 Tool Started/Completed，没有可关联的人工等待边界
- **THEN** 保守保留，不能凭工具名或无输出将全程标成 IDLE；允许用户显式前进下一记录。

#### Scenario: Session recovers after an interruption
- **WHEN** 存在明确恢复 terminal，最后可信活动至恢复边界之间有长空档
- **THEN** 扣除其他已知活动后可压缩估算空档，提示“中断空档（估算）”；不把恢复 duration 当成确切运行时间或确切 IDLE，不改变 terminal/outcome。

#### Scenario: Metadata changes inside idle
- **WHEN** 可压缩空档内有多次模式、Goal、用量或其他展示元数据变化
- **THEN** 所有事件沿单调映射按原逻辑顺序交付，不丢事件，也不因元数据心跳把一段空闲拆成永不压缩的小间隔。

#### Scenario: Snapshot has no recorded trailing endpoint
- **WHEN** 最后记录后没有可靠末端，或 session 打开未输入期间没有记录时间
- **THEN** 不用 now/mtime 添加等待或计算虚构 IDLE，现有快照消费完即结束。

### Requirement: Explicit replay advance remains observational

Replay SHALL 提供显式下一记录操作，以跨过不能自动判断的等待。它 SHALL 只推进全树播放位置到最近未交付的记录边界，保持原事件顺序与当前 Playing/Paused 意图，不改历史业务时长，不执行任何任务。正文 `]` 与显式 panel 点击可触发该操作；搜索编辑中的 `]` 只是查询字符，详情/帮助不将此键冒泡为全局推进。

#### Scenario: Advance while paused
- **WHEN** 用户暂停中选择下一记录
- **THEN** 依赖 reveal 正确收束、至少交付下一条边界后仍暂停；提示手动跨过的等待，未知时长不猜测，最终内容不变。

#### Scenario: Advance while playing
- **WHEN** 用户在 Playing 时从正文快捷键或任意局部焦点下显式点击下一记录
- **THEN** 推进至最近待交付边界后继续 Playing，保留原局部焦点；不发起任何历史动作。

#### Scenario: Advance key belongs to local search
- **WHEN** 搜索编辑器收到 `]` 字符，或详情/帮助接到该键
- **THEN** 查询正常编辑，详情/帮助遵循自身键位且不向全局冒泡；播放游标不因此前进。

#### Scenario: No remaining record
- **WHEN** 全部事件及 reveal 已完成
- **THEN** 下一记录禁用，页面继续可浏览，不重启或恢复 session。

### Requirement: Goal usage surfaces show measured cache-hit rates

Pager SHALL show a Goal-specific input cache-hit rate alongside Goal token usage in the compact status bar, detail overlay, and read-only Goal transcript details. It SHALL divide cached input by cached plus uncached classified input; unclassified input and historical consumption without categories SHALL NOT become zero-hit samples. In the compact top-right status bar, Goal metrics SHALL use the same compact v3 grammar as the ordinary session usage slot (`<tokens> tok · <cache>` or `<tokens>/<budget> tok · <cache>`, integer rounded cache percentage, `~<pct>% cache` when cache classification or total usage is incomplete, and `N/A cache` with no valid classified-input denominator). Detail overlays and read-only Goal transcript blocks SHALL retain two-decimal percentage precision and explicit `measured` qualifiers. Goal budget consumption and token-total completeness remain independent of this ratio.

#### Scenario: Fully classified Goal input

- **WHEN** a Goal has 200 cached and 300 uncached input tokens with no unknown usage
- **THEN** the compact top-right Goal status bar shows `580 tok · 40% cache` without a partial-measurement qualifier, while the Goal detail overlay shows `40.00%`.

#### Scenario: Partially classified or incomplete Goal input

- **WHEN** a Goal has classified input plus unclassified input, historical consumption without categories, or an incomplete usage marker
- **THEN** the compact top-right Goal status bar shows the rate from classified input with the `~` qualifier (`~40% cache`) and the detail overlay shows `measured 40.00%`; the unknown portion does not lower the percentage.

#### Scenario: No classified input

- **WHEN** a Goal has only unclassified input, only unknown consumption, or zero input
- **THEN** its compact status bar shows `N/A cache` and its detail overlay shows `N/A` rather than `0%` or an inferred cache miss.

#### Scenario: Other behavior modes without Goal

- **WHEN** Plan or Workflow is active without a Goal
- **THEN** the existing ordinary session usage status continues to show its session cache-hit rate in `<tokens> tok · <cache>` format.

### Requirement: Minimal welcome card belongs to a bound session epoch

Minimal mode SHALL commit a new-session welcome card after the root Agent has a bound session ID, so an intervening placeholder-to-bound visible-owner transition cannot erase the card. The card SHALL appear once for a cold new session and once for each subsequent `/new` session, before that session's committed conversation blocks.

#### Scenario: Cold session binding

- **WHEN** Minimal creates a placeholder Agent and draws before its session ID is bound
- **THEN** the welcome card remains pending; after binding, it commits into the bound owner's native terminal epoch and remains in scrollback as the first turn grows.

#### Scenario: New session after a completed turn

- **WHEN** the user enters `/new` after an earlier session has committed output
- **THEN** the new card commits after the new session binds, while the earlier session's terminal history remains available.

### Requirement: Replay task and status surfaces follow delivered history

Replay SHALL 用当前节点已交付事件构造普通被动 task/status 展示。任务列表 SHALL 复用普通行渲染、分组、排序、搜索和展开行为；已记录进度、duration、终态和状态归属 SHALL 保留。未记录的数据 SHALL 不从当前运行时补取，也不得用完整来源中的未来事实提前填充。

#### Scenario: Historical subagent is running
- **WHEN** 当前节点已交付子任务 spawn 或 progress，但尚未交付 terminal
- **THEN** 正常任务栏呈现该任务及已记录进度，点击/选择后可进入已交付的 child 过程；返回保持列表和正文阅读位置。

#### Scenario: Task finishes or mode changes
- **WHEN** subagent、后台任务、Workflow 或 schedule 的终态到达，或者 Goal/Behavior 切换、退出或 clear
- **THEN** 对应普通历史栏更新，不保留已撤销 Goal，不把模式切换当作独立任务完成，不混用父子节点状态。

#### Scenario: Inspect task without execution controls
- **WHEN** 用户在 Replay task 栏浏览、搜索、折叠或查看任务
- **THEN** 只操作本地列表或已捕获详情，停止、删除、审批、管理和当前 stdout 操作不可见且不可调用；缺失历史输出明确说明。

#### Scenario: Historical timers during compression and pause
- **WHEN** 播放加速、压缩 IDLE 或暂停
- **THEN** 任务与 Goal 已记录耗时保持原始业务意义，运行中的外推使用历史来源位置；暂停同时冻结展示，不能使用进程当前时间或压缩后播放耗时代替业务时间。

### Requirement: Resume restores ordered communication history

Resume SHALL 从同一 Timeline 截点恢复通信与普通正文，保留稳定 receipt/source/phase identity、原正文、来源时间和可验证锚点；历史恢复不得变成新对话或播放页面，不重新请求、消费通知、运行 Hook 或集中追加全部 receipt 到末尾。

#### Scenario: Reply is absent from display cache
- **WHEN** 历史含可验证请求/回复锚点和后继正文
- **THEN** 回复处于原历史区间，后继正文仍在其后，不依赖 updates cache。

#### Scenario: Reply already has a historical position
- **WHEN** reconnect 已保留同一 receipt
- **THEN** 原位保留一次，load 后不再追加副本。

#### Scenario: Child history is opened after resume
- **WHEN** 首次打开 child 历史
- **THEN** 使用相同顺序、样式与身份规则，不把通信另移到末尾。

#### Scenario: Incoming inquiry cache omits a phase
- **WHEN** 多个 source peer 使用相同 inquiry ID 或已有部分 phase
- **THEN** 按 peer、inquiry ID、phase 选择各自事实，不跨 peer 去重，不新建询问/审批。

#### Scenario: Historical anchor or body is absent
- **WHEN** receipt 无可验证锚点或其正文不可读取
- **THEN** 沿既有明确有界降级/缺失说明处理，不以文本、当前时间或重新执行伪造精确历史。

#### Scenario: Reconnect cursor crosses synthesized history
- **WHEN** 当前 cursor 不能证明同一 Timeline 截点的 receipt 已完整应用
- **THEN** 按原完整替换规则重建，不能因 display anchor 较早跳过该事实，重复 reload 不重复显示。

### Requirement: Unconfirmed drafts retain their original submission identity

Pager 对未确认发送恢复的草稿 SHALL 保留原 session/prompt identity、请求摘要、可用的不可变快照及接纳未知 disposition，并遵守既有草稿单源与大小限制。自动恢复不得生成新身份派发。原请求重试 SHALL 核对原输入且使用精确原快照；快照不可得时只能核对状态或显式新发送。编辑内容的新发送必须是显式新意图。迟到 ACK 不得覆盖新绑定或删除用户的新编辑内容。

#### Scenario: Draft is restored after an ambiguous send
- **WHEN** 发送响应丢失，客户端恢复文字和图片
- **THEN** 显示接纳尚未确认并关联原提交，不声称服务端未收到，不自动新建请求或重复执行。

#### Scenario: Original submission was already admitted
- **WHEN** 核对发现原输入已排队、执行或完成
- **THEN** 草稿恢复项关联原输入状态，不再派发另一输入，用户后续编辑保持可用。

#### Scenario: User edits an uncertain draft
- **WHEN** 用户修改尚未确认的原草稿并显式发起新发送
- **THEN** 展示旧提交的已知/未知状态，为新意图使用新身份；不会将修改后的内容重放到原身份。

#### Scenario: Local checkpoint fails before process exit
- **WHEN** 原提交身份或草稿内容未能保存到本地存储
- **THEN** 页面保留当前内存内容并显示未保存限制，不声称退出后必然能够恢复。

#### Scenario: Original request snapshot is unavailable after editing
- **WHEN** 草稿已保存新编辑内容，旧提交仅余 identity/摘要而精确快照不可得
- **THEN** 页面保留旧提交核对入口及新内容，不把新内容绑定旧 identity 重试，也不保存第二份冲突的草稿来源。

证据与实施入口：`crates/codegen/pager/src/app/root/dispatch/prompt.rs`、`crates/codegen/pager/src/app/session/mod.rs::InFlightPrompt` 及既有 local draft 路径。

### Requirement: Recovery resource protection exposes actionable limitations

因恢复依赖或证据不足跳过清理时，系统 SHALL 显示资源归属和具体保留原因，不报告删除成功。收尾状态 SHALL 区分已持久保全、仅内存暂存和无法保全；不得承诺在不可写存储与进程退出同时发生时恢复所有未提交内容。诊断与保留项列表 SHALL 有界。

#### Scenario: Automatic maintenance preserves an unresolved worktree
- **WHEN** 清理因未确认结果、未完成 snapshot 或引用无法校验而跳过 worktree
- **THEN** 用户可识别关联任务及保留原因，清理统计不把它算作已删除。

#### Scenario: Volatile result retention exceeds its allowance
- **WHEN** 未提交正文无法在内存预算内继续保留
- **THEN** 显示正文保全限制及已有持久证据的位置，不伪造内容已保存或任务仍在执行。

证据与实施入口：`crates/codegen/shell/src/session/storage/jsonl/mod.rs::cleanup_stale_sessions_sync`、`crates/codegen/workspace/src/worktree/mod.rs`、第一项新增的运行健康展示。

### Requirement: Search-cache recovery epochs are scoped to index identity
Search-cache recovery SHALL associate quarantine and recreation epoch changes with the effective search-index path. Query and bootstrap work SHALL observe changes only for the index they use. Healing one index SHALL NOT trigger rebootstrap or invalidate the completed-bootstrap marker for a distinct root. Replacing an index at the same effective path SHALL invalidate work already in progress for that index.

#### Scenario: One root is healed while another root bootstraps
- **WHEN** the cache for root A is quarantined or recreated while root B has an active query or bootstrap
- **THEN** root A observes its epoch change and root B's epoch and completion decision remain unchanged.

#### Scenario: Same-root replacement during bootstrap
- **WHEN** an index at root A's effective path is replaced while root A is bootstrapping
- **THEN** that bootstrap withholds or clears its stale completion marker and retries through the existing bootstrap path.

#### Scenario: Two roots heal concurrently
- **WHEN** separate roots undergo cache recovery concurrently
- **THEN** each recovery advances only its own index identity, and both roots can complete using their own bootstrap lease and marker.

### Requirement: Live turn terminals classify stop reasons explicitly
Pager SHALL treat only known successful terminal stop reasons as successful completion. Unknown or missing stop reasons SHALL NOT produce a completion marker or success notification; they SHALL be surfaced as a failure. Existing cancellation, provider error, and rate-limit handling remains distinct.

#### Scenario: Unknown or interrupted stop reason
- **WHEN** a live durable terminal has an unknown reason or `interrupted`
- **THEN** Pager finalizes the matching prompt as a failure and emits no success notification.

#### Scenario: Known successful stop reason
- **WHEN** a live durable terminal has `end_turn`, `max_tokens`, `max_turn_requests`, or `refusal`
- **THEN** Pager emits the existing completion behavior.

#### Scenario: Duplicate terminal
- **WHEN** a terminal for the already-finalized prompt is delivered again
- **THEN** it does not add another marker or repeat teardown/notification.

### Requirement: Live Workflow clears obey revision ordering
The live Workflow projection SHALL reject a positive-revision update whose revision is not newer than the accepted revision for that same run, including `cleared` updates. A revisionless clear SHALL retain the existing compatibility behavior; a revisionless non-clear update SHALL NOT resurrect a cleared run.

#### Scenario: Stale positive-revision clear
- **WHEN** a newer Workflow revision for a run has been accepted and an older positive-revision clear arrives
- **THEN** the clear is ignored without changing the run, revision high-water mark, tombstone, or running block.

#### Scenario: Newer positive-revision clear
- **WHEN** a clear arrives with a positive revision newer than the accepted revision
- **THEN** the run is removed and its clear tombstone and revision are recorded.

#### Scenario: Revisionless clear compatibility and stale replay
- **WHEN** a revisionless clear arrives, followed by a revisionless snapshot for the same run
- **THEN** the clear applies under the existing compatibility rule and the later snapshot cannot resurrect the run.

### Requirement: Plan interview partial actions preserve freeform notes
Plan-mode `Chat about this` and `Skip interview` responses SHALL preserve non-empty selected freeform text in the existing per-question `annotations.notes` field. Their `partial_answers` SHALL continue to contain selected option labels, or `Other` when the answer has only freeform text. The tool result shown to the model SHALL include both the partial answer and its notes. Empty or unselected freeform input SHALL NOT be sent.

#### Scenario: Chat about this includes a freeform-only answer
- **WHEN** the user enters non-empty freeform text for a Plan question and chooses “Chat about this”
- **THEN** the response carries `Other` in `partial_answers` and the exact text in that question's `annotations.notes`, and the model-facing tool result includes the text.

#### Scenario: Skip interview includes option and freeform notes
- **WHEN** the user selects an option, enters non-empty freeform text, and chooses “Skip interview”
- **THEN** the response preserves the option label and exact text separately, and the model-facing tool result includes both.

#### Scenario: Unselected freeform input is omitted
- **WHEN** freeform input is empty or not selected when either partial action is submitted
- **THEN** no notes annotation is emitted for that question.

### Requirement: Offline transcript reads detect missing committed user echoes

Offline transcript SHALL 从已验证输入事实及其原始 display 来源重建用户 echo，保持 exact message/prompt identity、块顺序、display text 和 hide 语义；必要 display 来源缺失或损坏 SHALL 明确失败，不用模型包装后的文本替代。符合条件的 turn terminal SHALL 从对应 durable 事实与原 prompt identity 重建，不猜测 stop reason；recovery-only terminal 不伪装用户完成。

#### Scenario: A committed user echo is missing
- **WHEN** 输入已提交且无独立展示缓存
- **THEN** 原 display 来源完整时直接重建；必要来源缺失则明确失败，不从模型包装文本或相邻消息补齐。

#### Scenario: A matching complete echo exists
- **WHEN** 输入事实含完整 display 来源及可验证身份
- **THEN** 只派生一份正确 echo，不需要磁盘展示缓存，也不修改来源。

#### Scenario: A user echo is truncated or missing a block
- **WHEN** 原 display 来源缺块、损坏或与身份/指纹不符
- **THEN** 明确报错，不按邻近消息、时间或当前模型上下文补齐。

#### Scenario: A terminal row is missing
- **WHEN** 可展示的 terminal 无法关联原 prompt 或缺少必需终态数据
- **THEN** 不虚构完成或原因，读取明确失败。

#### Scenario: A prompt was removed by rewind
- **WHEN** prompt 只在被舍弃分支中
- **THEN** 不展示它，其无展示 echo 不构成当前分支缺失。

### Requirement: Offline transcript reads detect missing durable Workflow and Control projections

Workflow、Goal、Control、CurrentMode 的持久展示 SHALL 由捕获截点内对应版本的 typed 事实或不可变引用完整重建，来源绑定 identity、revision 与展示位置，不再要求独立展示账本或只有 digest 的 expectation。必要来源缺失、损坏或冲突 SHALL 明确失败；不得借用邻近 revision、可变 manifest 或当前 runtime。观察不修复磁盘、不授予执行权威。

#### Scenario: Durable Workflow row is missing
- **WHEN** 捕获 Timeline 含完整合法的 Workflow/Goal/Control/CurrentMode 事实及来源
- **THEN** 离线读者直接派生对应历史，即使不存在 updates 文件也成功。

#### Scenario: Durable Goal or CurrentMode row is missing
- **WHEN** Goal/CurrentMode 事实已提交且未交付展示
- **THEN** 必要版本来源完整时直接重建；来源缺失或损坏则明确失败，不以当前 runtime 状态代替。

#### Scenario: Existing history has no projection expectation
- **WHEN** 新格式历史使用完整 typed 来源而不含旧 expectation，或读到不支持的旧格式
- **THEN** 前者按新格式校验并派生，后者明确 schema 拒绝；不猜测缺失事实、不双读旧 updates。

#### Scenario: Durable Control row has changed
- **WHEN** 需要的版本来源缺失、checksum 错误或身份/revision 冲突
- **THEN** 明确拒绝，不以其他版本替换。

#### Scenario: Ephemeral Workflow or Control snapshot
- **WHEN** 纯瞬时/coalesced 更新未获持久展示义务
- **THEN** 其缺失不使读取失败，也不新增永久事实。

#### Scenario: Captured frontiers exclude a later projection
- **WHEN** 捕获后发生新状态提交
- **THEN** 不混入本次历史，固定截点保持不变。

#### Scenario: A cache-missing expectation still reserves its event identity
- **WHEN** durable 事实尚未交付或已被 rewind 隐藏
- **THEN** 身份仍占用，cold writer 不复用该 identity。

### Requirement: Resume displays and restores suspended work

执行型 resume SHALL 自动恢复所选挂起 root 的任务树，显示恢复中、已运行或具体受阻原因。挂起的 child SHALL 显示为挂起而非取消；操作中断与 Agent 任务状态 SHALL 分别展示。普通历史浏览 SHALL 不启动 child、provider 或工具。恢复提示 SHALL 不冒充新的用户任务、授权或重复完成通知。Tasks 面板 SHALL 从所选 Timeline 历史恢复已结算后台命令的终态。

#### Scenario: Resume after terminal application update
- **WHEN** 用户退出后更新 Terminal app，再通过 `grow resume` 打开挂起会话
- **THEN** 原任务树自动续接，已完成结果仍可见，未完成 child 无需逐个手动重启，原父等待关系保持。

#### Scenario: A command could not be confirmed stopped
- **WHEN** 挂起记录包含 OutcomeUnknown 命令
- **THEN** 同时显示任务可恢复与该操作结果未知，不用“已冻结”暗示外部命令已经停止。

#### Scenario: Resume after a background command was settled during suspension
- **WHEN** resume 所选历史保留后台命令的开始记录和同一 task ID、tool-call ID 的 `CommandsSettled` 终态，包括来自较早挂起操作的结算
- **THEN** Tasks 面板恢复同一行的终态及记录时间，已中断命令不显示为 Running，已有普通完成记录时不重复投影，不重新执行命令或发送完成通知。

目标入口：`crates/codegen/pager/src/app/acp_handler/`、`crates/codegen/shell/src/agent/mvp_agent/acp_agent.rs::load_session`。

#### Scenario: A foreground command moved to the background before suspension
- **WHEN** 恢复已结算的命令且该命令曾在前台执行
- **THEN** Tasks 按结算中的真实起止时间展示完整耗时。旧结算缺失时间时使用现有记录时间，仍恢复终态。

### Requirement: Plan presentation preserves actual progress and waiting

客户端 SHALL 区分计划业务状态、执行活动、等待依据、结果交付及验收。turn 结束 SHALL NOT 把未完成的 in_progress 显示成 completed。Grow 投影 SHALL 携带 session/工作范围/步骤与执行关联的稳定身份；仅支持粗粒度 ACP 的客户端 SHALL 保守呈现，不靠显示完成消除 spinner。

#### Scenario: CS-01 Turn ends with unfinished TODOs
- **WHEN** 模型回合结束但计划项仍未完成，或工作已结构化等待 child/命令/用户
- **THEN** 页面显示真实未完成/等待状态，等待有可查看依据；刷新、headless 和恢复不出现先完成后回退的假状态。

#### Scenario: CS-02 Generic ACP cannot express waiting
- **WHEN** 客户端只能表示 pending/in_progress/completed
- **THEN** 未完成等待保留保守的 in_progress 及支持的说明，不映射为 completed；Grow 客户端通过稳定引用显示完整状态。

证据与实施入口：`crates/codegen/shell/src/session/actor/turn/settlement.rs::emit_turn_end_plan_cleanup`、`crates/codegen/shell/src/session/acp_conversion.rs::acp_plan_update`、`crates/codegen/pager/src/{app/acp_handler,headless/reducer}`。

### Requirement: Linked plans and unapplied changes are inspectable

用户 SHALL 能从父项查看关联执行及 child 自己的计划，区分待重规划、已处理、已交付待验收、要求变更待复核和终态未应用。父子列表 SHALL 保持各自所有权，不以子项数生成假总进度。查看、恢复展示和 replay SHALL 只投影已有事实，不触发模型工作。

#### Scenario: CS-03 Parent changes a step with active and completed children
- **WHEN** 同一父项关联一个活跃 child 和一个已结束 child 后被修改
- **THEN** 活跃 child 显示待检查/处理结果，已结束 child 显示变更未应用且原结果仍可查看；父级可明确决定复用或另委派。

#### Scenario: CS-04 Inspect a nested plan during replay
- **WHEN** 用户展开 grandchild 或播放导出的会话树
- **THEN** 只显示已交付历史中的本地计划/关联/等待，无模型调用、通知消费或旧任务复活；不同 session 的同名 step 不合并。

证据与实施入口：`crates/codegen/pager/src/app/agent_view`、`crates/codegen/pager/src/headless/reducer`、现有 session/child 状态核对与 transcript replay 投影。

### Requirement: Plan previews resolve the canonical reviewed artifact
/view-plan 和计划预览 SHALL 从后端候选引用解析不可变正文与版本，不依赖 legacy plan.md 或残留审批缓存决定当前内容。引用变化 SHALL 使旧审阅决定失效并提示重新审阅。

查询 SHALL 使用有界异步读取，不阻塞 Pager render/输入路径；返回值与评论 SHALL 绑定 session、当前查看请求和候选版本。

#### Scenario: Only the immutable artifact exists
- **WHEN** 审批 view 已不存在且没有 legacy plan.md，但候选 artifact 有效
- **THEN** 仍能查看正确版本，界面展示与后端审批依据一致。

#### Scenario: Preview returns after session or version changes
- **WHEN** v1 正文请求尚未返回时用户切换会话、关闭重开预览或当前候选替换为 v2
- **THEN** 旧返回不覆盖当前展示，v1 评论被保留并标记原版本，不自动套用到 v2 相同行号。

实施入口：`crates/codegen/pager/src/app/agent_view/plan.rs::plan_body_for_preview`、`slash/commands/view_plan.rs`。

### Requirement: Plan dismissal and defer expose different decisions
客户端 SHALL 区分收起、保留稍后审阅、批准并执行、要求修改和放弃，保留可发现入口、用户草稿及相关评论。收起仅改变展示；保留是否成功以后台接纳为准。界面 SHALL 保留 Grow 最顶部 task 布局，不依赖统一 Dock。

#### Scenario: Collapse and reopen review
- **WHEN** 用户收起 v1 后重新打开
- **THEN** 查看同一版本且未产生批准/拒绝/执行，输入草稿不丢失。

#### Scenario: Defer request is not acknowledged
- **WHEN** 保留请求的接纳结果未确认
- **THEN** 显示未确认并保留内容，不以本地关闭卡片宣称持久保留成功。

#### Scenario: Retained preview review shortcut reaches its action
- **WHEN** retained Plan preview 显示 `r review`，同时存在尚未结束的行为切换确认提示
- **THEN** `r` 仍 dispatch 此预览的 Review action，并沿用当前 session/submission binding；行为确认提示不得在根输入路由中吞掉该快捷键。

实施入口：Pager Plan view、原焦点/草稿 owner、Shell typed control response。

### Requirement: Plan execution feedback waits for authoritative admission
批准执行后客户端 SHALL 区分接纳处理中、已接纳、明确拒绝和状态未确认；在决定未获权威确认前保留候选与评论，不允许相互冲突的决定被乐观视为成功。

#### Scenario: Storage admission is closed
- **WHEN** 后端因准入或持久化故障未接受执行
- **THEN** 候选保持可审阅，展示受阻/未确认原因，不清空或再次作为普通 prompt 提交。

#### Scenario: Review waits for suspended session restoration
- **WHEN** retained Plan 的查看或 Review 请求与 `session/load` 的 suspended-tree 恢复并发，且 Actor 已注册但恢复屏障尚未完成
- **THEN** 请求等待 load 完成后再读取或决定候选，不把仍关闭的 runtime execution gate 当作 Plan review 拒绝。

实施入口：Pager Plan action/response、现有 Shell approval/Control ACK。

### Requirement: Explicit skill loads reuse visible Skill interactions
主窗口 SHALL 使用现有 Skill 行的折叠、展开和正文查看交互呈现显式加载，以结构化身份和实际状态驱动，不以路径或模型文字推断成功。用户与模型来源 SHALL 沿同一 ACP 工具行投影与回放管线关联真实加载身份。行 SHALL 显示技能名称、来源及加载中、已加载、失败或取消结果；准备完成但未发布 SHALL 保持加载中，提交未知 SHALL 明确可见，Loaded SHALL 晚于权威发布。终态 SHALL 更新原行。

#### Scenario: Forced load becomes visible
- **WHEN** 用户技能输入开始实际加载并随后成功提交
- **THEN** 主窗口显示对应名称的加载中行，提交确认后原行变为已加载，不需要额外模型文字确认。

#### Scenario: Failure and cancellation
- **WHEN** 加载被拒绝、正文读取失败或明确取消
- **THEN** 原 Skill 行显示真实结果和可展开原因，不显示成功标记；尚未派发的引用不冒充已加载。

#### Scenario: Multiple skills collapse
- **WHEN** 多个显式 Skill 行出现且用户折叠正文
- **THEN** 每行仍保留名称和结果，显式 Skill 不参加匿名数量合并；无需新分组器或面板。

#### Scenario: Collapsed rows distinguish resources of the same skill
- **WHEN** 同一技能先加载主说明，随后显式加载包内资源，用户在实时或历史回放中查看折叠行
- **THEN** 资源行 SHALL 在标题中显示调用指定的技能内相对路径，主说明行保留原技能标题，各行沿用对应调用的加载状态。

#### Scenario: Expand resolved snapshot
- **WHEN** 用户展开已提交 Skill 行
- **THEN** 展示真实来源、调用参数及实际提交正文快照，不读取最新文件来替换显示内容。

#### Scenario: Group fails after some bodies are prepared
- **WHEN** 用户组的一些正文已准备，但另一项失败导致整组未发布
- **THEN** 出错项显示失败，已开始的其余项显示取消及未注入原因，未派发项只作未执行说明；没有任何项提前显示 Loaded。

#### Scenario: Execution terminates after a confirmed load
- **WHEN** 加载已确认发布，但首次关联模型步骤尚未获得已接纳响应就终止
- **THEN** 历史 Skill 行保留当时的 Loaded，所属输入或回合明确显示后续执行未完成；不能把该行解释为内容已被模型成功处理。

证据入口：`crates/codegen/pager/src/scrollback/blocks/tool/read.rs` 的 Skill 标题和内容查看、`tool/mod.rs` 的 VerbGroupKind，以及 `crates/codegen/pager/src/acp/tracker.rs` 的状态和回放接收。

### Requirement: Skill display distinguishes file reads and historical results
普通文件读取 SHALL 保持 Read 语义，初始化预加载 SHALL 不伪造显式调用行。normal、minimal、恢复回放与 headless SHALL 从相同加载事实呈现名称、来源及结果；历史成功 SHALL 不表示技能永久生效。

#### Scenario: Review SKILL.md as a file
- **WHEN** 文件工具读取名为 SKILL.md 的文件或 skills 目录中的 Markdown
- **THEN** 显示文件读取，不仅凭路径显示为技能加载成功。

#### Scenario: Replay and headless output
- **WHEN** 已提交加载结果被 normal/minimal 客户端回放或输出到 headless
- **THEN** 各入口保持相同身份与结果，headless 提供对应结构化信息，不重复执行加载或追加成功行；历史 replay 将 terminal ToolCall 与其前序 ToolCallUpdate 折叠时，仍保留 Skill 的 canonical tool identity 和 raw output（source / prepared body），并生成与实时 terminal ToolCallUpdate 相同的配对结果。

#### Scenario: Loaded history after compaction
- **WHEN** 用户查看压缩前的成功加载记录
- **THEN** 展示当时加载结果，不新增“当前持续生效”的技能状态承诺。

证据入口：`crates/codegen/pager/src/scrollback/blocks/tool/read.rs`、`crates/codegen/tools/src/implementations/skills/types.rs` 的 skill_name_from_path，以及现有 normal/minimal/headless 更新管线。

### Requirement: Confirmed quit waits for session tree suspension

Ctrl+C SHALL retain its existing composer/local-control behavior and cancel the current turn through the explicit cancellation path. It SHALL NOT request Quit, arm exit confirmation, suspend the tree, or escalate repeated cancellation into exit. At idle it SHALL remain local or a no-op. The default half-page-down shortcut SHALL be uppercase D so it does not conflict with Quit. The default global Quit shortcut SHALL be Ctrl+D, confirmed by a second press of the same shortcut within the existing one-second PendingAction window. The first press SHALL preserve drafts, admitted queues, current turn and Goal state without starting suspension. Expiry or another key SHALL clear the pending confirmation. Welcome, normal/minimal execution views and Dashboard SHALL use this same default confirmation; local scroll/input widgets SHALL NOT consume the registered global Quit key.

Confirmed Quit SHALL request suspension of every session tree owned by the exiting process and exit only after the required durable boundaries and writer retirement. A child view SHALL resolve to its canonical root. Confirmed exit SHALL wait for the same suspension request through durable completion and writer retirement without a fixed overall deadline. Pending UI SHALL show that waiting continues automatically and offer explicit force quit with a recovery warning. Suspension SHALL retain ownership and command interruption rules. Repeated Quit input while an exit operation is Pending SHALL coalesce without another request or force quit. While Unconfirmed, a newly confirmed Quit SHALL dispatch the existing explicit retry path with a fresh request identity; r retry and explicit f force quit SHALL remain available. Error and recovery controls SHALL remain visible across Welcome, Agent, Dashboard and minimal rendering, with control space reserved even on a narrow terminal. Stale responses SHALL NOT settle a newer request. Cancel and emergency force quit SHALL remain distinct actions. Read-only surfaces SHALL not start execution.

#### Scenario: Ctrl C preserves composer behavior
- **WHEN** the composer has a draft and the user presses Ctrl+C
- **THEN** its existing clear/local behavior runs without exit confirmation or a suspension request; subsequent Ctrl+C can cancel a running turn once the composer no longer consumes it.

#### Scenario: Ctrl C cancels or retries cancellation
- **WHEN** a turn is running or already cancelling and the composer does not consume Ctrl+C
- **THEN** Pager requests or retries cancellation; repeated Ctrl+C never produces Quit or tree suspension.

#### Scenario: Ctrl C at idle
- **WHEN** an execution view is idle, including minimal mode, or Welcome/Dashboard receives Ctrl+C
- **THEN** local input/view behavior may run but the application does not exit or arm Quit.

#### Scenario: First and second default Quit press
- **WHEN** Ctrl+D is pressed once and then again within one second
- **THEN** the first press only arms confirmation while preserving work and drafts; the second enters the existing tree suspension and exit path once.

#### Scenario: Confirmation expires or is interrupted
- **WHEN** the second Ctrl+D occurs after expiry, or another key including Ctrl+C intervenes
- **THEN** the prior arm cannot confirm exit; a fresh pair is required.

#### Scenario: Repeated Quit while persistence is pending
- **WHEN** the confirmed exit is waiting for persistence and another Quit key arrives
- **THEN** the same request remains, with no additional cancellation or forced process exit.

#### Scenario: Saving takes longer than five seconds
- **WHEN** a confirmed exit is still waiting for the checkpoint, tree barrier or writer retirement after five seconds
- **THEN** Pager keeps waiting on the same request, shows the explicit force option and its recovery risk, and exits normally when the original request confirms suspension.

#### Scenario: Suspension remains unconfirmed
- **WHEN** a required confirmation fails
- **THEN** Pager reports unconfirmed and offers retry or explicit force quit without reporting successful suspension; repeated Ctrl+D does not select force quit.

#### Scenario: Nested and multiple roots
- **WHEN** a confirmed quit starts from a child view or owns multiple root trees
- **THEN** each owned root is suspended with its descendants; another owner's independent sessions are unaffected, and local transcript/selection behavior cannot replace global Quit confirmation.

#### Scenario: Quit is retried after failure
- **WHEN** suspension is unconfirmed and the user presses the same configured Quit shortcut twice within one second
- **THEN** the first press preserves the unconfirmed operation, the second starts the normal retry with a fresh request identity, and an old response cannot settle it.

#### Scenario: Error text is long or terminal is narrow
- **WHEN** an unconfirmed exit error wraps beyond its available rows, including on Welcome
- **THEN** the English retry/force controls retain visible reserved space and remain usable without selecting force through Ctrl+D.

#### Scenario: Minimal has an unconfirmed exit
- **WHEN** minimal rendering owns the live viewport and exit suspension is pending or unconfirmed
- **THEN** it uses the shared English exit status and controls with reserved viewport space, even when startup or another panel would normally render; failure is not silently hidden.

### Requirement: Active Plan has an inspectable top status entry

Plan Behavior 活跃时，Pager SHALL 在既有顶部状态栏展示当前 Plan 阶段入口；入口 SHALL 独立于 TODO 是否存在及前端是否缓存 artifact 正文。用户点击 SHALL 沿既有审批视图或 session 绑定的只读 artifact 查询，在计划详情中查看完整正文，不批准计划、不启动执行。Plan 模式中的 TODO task、进度徽标及任务面板 SHALL 独立保留，不被计划详情替换。非活跃 Plan 的 retained/配置展示继续要求有效预览来源。

#### Scenario: Executing Plan without cached body or TODO
- **WHEN** session 已投影为 Plan Executing，但前端没有审批视图、正文缓存或 TODO
- **THEN** 顶部仍显示 Plan Executing，点击会查询该 session 的 canonical artifact 并沿既有版本校验展示。

#### Scenario: Drafting has no submitted artifact
- **WHEN** Plan Drafting 尚未提交正文，用户查看顶部入口
- **THEN** 顶部显示 Drafting；点击后若后端尚无 artifact，沿原查询路径说明尚无计划，不伪造内容或发起模型工作。

#### Scenario: Plan phase changes or exits
- **WHEN** Plan 的权威投影在 Drafting、AwaitingApproval、Executing、Amending 间改变，随后退出
- **THEN** 顶部随投影更新阶段；退出后依原 retained/配置与有效缓存条件显示，不残留活跃阶段。

#### Scenario: Plan details and TODO progress coexist
- **WHEN** Plan 活跃且存在已提交的执行 TODO
- **THEN** 顶部 Plan 入口打开完整计划详情，TODO 入口仍打开任务列表；查看计划及退出 Plan 不更改 TODO 状态。

实施入口：`crates/codegen/pager/src/app/agent_view/{plan.rs,render.rs,mouse.rs}`、`app/root/dispatch/modes.rs`。

### Requirement: Completed Plan details separate the full report from the summary

Plan 完成后，客户端 SHALL 保留顶部已完成状态入口，详情 SHALL 以 Plan 和 Result report 两个 Tab 分别展示原计划与原始完整报告，并支持键鼠切换。完成详情 SHALL 为只读，不能复用审批或评论操作；TODO 入口与状态独立保留。主视图 SHALL 显示正常的简短总结，不以完整报告或 artifact 占位引用替代。下一次成功的手动 Behavior 选择 SHALL 清除已完成入口及缓存；完成自动退出、恢复、拒绝或待确认不能提前清除。已失效的查询响应 SHALL NOT 复活旧详情。

#### Scenario: Complete and inspect the report
- **WHEN** Plan 已完成并持久退出 Normal
- **THEN** 主视图显示 summary，顶部显示已完成 Plan；打开详情可在原计划与原始完整报告间切换，TODO 不被清空，报告页不能审批或发送评论。

#### Scenario: Restore a completed Plan
- **WHEN** 完成后重新连接或恢复 session，且用户未再次手动选择 Behavior
- **THEN** 完成入口仍可发现，通过 canonical 查询可恢复两份内容，不触发模型工作或重做执行。

#### Scenario: Clear on the next successful manual selection
- **WHEN** 用户随后成功手动选择任意 Behavior，包括当前 Normal
- **THEN** 清除完成状态栏、完成详情与对应缓存；迟到的旧查询不能重新打开。

#### Scenario: Selection is not accepted
- **WHEN** Behavior 选择被拒绝、仍待确认，或仅收到完成后的自动退出更新
- **THEN** 已完成入口及报告保持可查看。

#### Scenario: Other Plan control results
- **WHEN** 提交、修订或取消成功，或者完成输入非法
- **THEN** 显示真实审批、取消或错误消息；失败不修改原 Plan，不生成 unavailable 占位。

### Requirement: Transcript tree export syncs files portably

CLI transcript tree export and trajectory archive preparation SHALL sync each completed transcript file before reporting successful preparation. CLI tree publication SHALL sync the target parent after the no-replace rename. Directory-entry syncing SHALL be attempted only on platforms where the standard filesystem API supports opening directories; errors from attempted directory syncs SHALL fail the operation. Unsupported directory opening on other platforms SHALL NOT prevent export. File creation, write, sync, archive creation, and publication errors SHALL remain failures and SHALL NOT be treated as successful output.

#### Scenario: Windows prepares a transcript tree
- **WHEN** a valid parent and child transcript tree is generated on Windows
- **THEN** each transcript file is fully written and synced, directory traversal does not attempt to open a directory as a regular file, and the export or archive can complete.

#### Scenario: Unix directory sync fails
- **WHEN** syncing a transcript directory on a platform that supports directory handles returns an error
- **THEN** tree preparation fails and the caller does not publish or return a successful archive.

#### Scenario: Transcript file sync fails
- **WHEN** a transcript file cannot be written or synced on any platform
- **THEN** tree preparation fails and the incomplete output is not published or returned as a successful archive.

#### Scenario: Publication parent sync fails after rename
- **WHEN** the no-replace rename succeeds but syncing its parent directory fails
- **THEN** CLI export returns an error without success feedback; the already published complete tree may remain at the target and is not removed.

#### Scenario: HTTP archive response completes or is abandoned
- **WHEN** the trajectory download response reaches end-of-stream or its client drops the response before consuming the full archive
- **THEN** the handler releases the temporary archive in either case, while a fully consumed response contains the complete valid archive.

### Requirement: Image recovery is one visible operation row

When a text-only model requires image recovery, the client SHALL render the recovery lifecycle as one ordinary operation row with a stable operation identity, not as a NOTICE or a fabricated model tool call. The row SHALL show a running indicator while the configured vision model is called, update in place when local OCR begins, and reach a clear English terminal state for success, partial success, failure, or cancellation. Repeated updates and session replay SHALL update or reconstruct that same row. Cursor reconnect SHALL merge a repeated operation into the existing row while preserving its EntryId. Root and child session notifications SHALL project the operation into the scrollback belonging to the owning session. A terminal row SHALL not retain a running indicator or be reopened by late progress.

#### Scenario: Vision recovery succeeds
- **WHEN** the configured vision model converts one image
- **THEN** the running row settles in place to `Converted 1 image`.

#### Scenario: OCR follows vision recovery
- **WHEN** vision recovery fails or is unavailable and local OCR starts
- **THEN** the existing row changes to show OCR progress and then settles to the final result, without adding a second progress row.

#### Scenario: Recovery is partial or fails
- **WHEN** only some image groups are converted, or no recovery source succeeds
- **THEN** the same row reports the converted and unconverted counts, or a clear failure state, in English.

#### Scenario: Recovery is cancelled or replayed
- **WHEN** the owning operation is cancelled or its persisted lifecycle is replayed
- **THEN** the row reaches a terminal state when the owning turn is terminal, while a genuinely active reconnect remains running; replay never creates duplicate rows for updates sharing the operation identity.

#### Scenario: Offline snapshot ends during recovery
- **WHEN** an offline transcript snapshot ends without a terminal event for a running recovery operation
- **THEN** the read-only projection stops its running indicator and labels the row `Image recovery incomplete at snapshot`, without changing persisted history or claiming that the operation failed or was cancelled.

#### Scenario: Driver RPC wins the terminal race
- **WHEN** the driver's prompt response arrives before the durable turn notification
- **THEN** the shared exact-prompt terminal boundary settles that prompt's operation once; a stale terminal for another prompt has no effect.

#### Scenario: Resident reconnect restores an active conversion
- **WHEN** reconnect finishes with an authoritative active foreground prompt
- **THEN** only that prompt's unfinished conversion remains animated after generic replay cleanup; older unfinished rows stop, and a failed reload labels unresolved conversion status unavailable.

#### Scenario: Cursor reconnect merges a live completion
- **WHEN** cursor reload 前 scrollback 已有某 operation 的 Started 行，reload 期间该 operation 收到 Completed，随后 cursor tail 合并成功
- **THEN** 最终 scrollback 仅有该 operation 的一行，保留 reload 前行的 EntryId，并显示 Completed 内容且不再运行。

#### Scenario: Terminal recovery ignores late progress during merge
- **WHEN** cursor reconnect 合并的旧行已是终态，而 tail 对同一 operation 含迟到的 running progress
- **THEN** 保留原 EntryId 与终态内容，行保持非运行，且不重复输出已提交的行。

#### Scenario: Child image recovery lifecycle is projected
- **WHEN** child session 通过 live 通知或 transcript replay 发送同一 operation 的 Started、进度及 Completed lifecycle
- **THEN** 对应 child view 显示且只显示一个 operation 行，更新复用该行并在终态停止运行；parent view 不冒领该 child 行。

#### Scenario: Child replay and late progress preserve a terminal row
- **WHEN** child lifecycle replay 重复已终态 operation，或终态后到达迟到进度
- **THEN** 终态内容保持且运行状态为 false，不产生重复行。

#### Scenario: Child prompt completion settles unfinished recovery
- **WHEN** child 当前 prompt 的 `TurnCompleted` 到达但 operation 没有自己的终态通知
- **THEN** 只结束该 child 当前 prompt 的 unfinished recovery；其他 prompt 的 stale terminal 不改变当前行。

#### Scenario: Child history replay preserves durable recovery order
- **WHEN** Pager 从 child 的持久化 history 恢复 ImageRecovery lifecycle 与 ACP 输出
- **THEN** 两类事件按 Timeline 的来源/展示锚点顺序投影，recovery 行处在其原始会话位置，并按随后匹配的 prompt terminal 收尾。

### Requirement: Unchanged Agent and Sampling selections do not claim a switch

Pager SHALL show an applied success notice for an Agent or Sampling selection only when applying it changes the effective selection. Agent no-op comparison SHALL continue to use the fully built runtime-equivalent profile and role prompt. Sampling model identity SHALL use the provider-qualified `ModelId`; reasoning effort is a separate selection attribute, and changing effort SHALL count as a real Sampling change even when the provider/model identity is unchanged. An unchanged selection SHALL still retain its authoritative terminal receipt, but it SHALL NOT synthesize a switch notice during terminal receipt repair or replay. While a control is Pending or Applying, the compact progress status SHALL omit a transition label when its current and desired targets are equal, without changing control admission or lifecycle state.

#### Scenario: The active Agent is selected again

- **WHEN** a requested Agent builds to a profile runtime-equivalent to the active Agent, including its role prompt
- **THEN** the control receives its normal applied receipt without an “Agent switched” success notice

#### Scenario: The active provider/model and effort are selected again

- **WHEN** a requested Sampling target has the active provider-qualified model ID and effective reasoning effort
- **THEN** the control receives its normal applied receipt without a “Sampling switched” success notice

#### Scenario: Effort changes on the active provider/model

- **WHEN** the provider-qualified model ID is unchanged but the requested reasoning effort differs
- **THEN** the change remains an applied Sampling change and retains its success notice

#### Scenario: An unchanged target is pending or applying

- **WHEN** a Pending or Applying control projection has equal current and desired targets
- **THEN** the compact progress status omits a transition label while the control remains in its normal lifecycle

#### Scenario: Same Agent identity has a changed profile

- **WHEN** the requested Agent has the same selector identity but its built profile is not runtime-equivalent to the active profile
- **THEN** the Agent runtime is replaced and the applied success notice remains visible

#### Scenario: A no-op receipt needs repair

- **WHEN** an applied no-op terminal projection is retried or repaired after its durable receipt was recorded
- **THEN** the receipt is restored without synthesizing a switch notice

### Requirement: Received agent messages use communication tool rows

Pager SHALL project an agent message receipt with valid structured identity as an ordinary communication tool row in the receiving Session. The row SHALL use the durable receipt ID for deduplication, show `Message from <source>` or `Reply from <source>` from structured facts, and display `Received` as its terminal status. A durable receipt SHALL NOT be shown as processing, consumed, read, executed, or completed work. The row SHALL preserve the complete message body and inspectable receipt/source/reply metadata. Notices without valid structured message identity SHALL remain finite notices.

#### Scenario: A parent message is durably received
- **WHEN** the receiving Session projects a valid parent-message receipt
- **THEN** its history contains one `Message from <source>` tool-style row with `Received` status, the original message body and inspectable receipt data; the row does not claim the child consumed or acted on the message.

#### Scenario: A reply is durably received
- **WHEN** a Session projects a valid agent-reply receipt with a structured `reply_to`
- **THEN** its history contains one `Reply from <source>` tool-style row with `Received` status and preserves the reply reference and original body in details.

#### Scenario: Duplicate delivery or replay uses a different transport event ID
- **WHEN** the same receipt is projected live, on replay, or after reconnect with different transport event IDs
- **THEN** the durable receipt identity keeps one row, and a previously committed Minimal receipt is not printed again.

#### Scenario: Receipt belongs to a child Session
- **WHEN** a child Session receives a valid message while another view is selected
- **THEN** the row belongs to that child's history without switching the selected view or entering the parent's history.

#### Scenario: A received row does not suppress the child's first transcript replay
- **WHEN** a child view contains only a user prompt and a valid receipt before its remaining updates have been replayed
- **THEN** replay restores the remaining child history after the receipt without duplicating it; an ordinary tool row still suppresses replay when history is already present.

#### Scenario: Message body is unavailable or notice identity is invalid
- **WHEN** a valid receipt has no recoverable body, or a notice lacks valid structured receipt identity
- **THEN** the valid receipt row retains its identity and shows `Message unavailable`; the invalid notice remains a bounded finite notice and does not enter a running-row lifecycle.

### Requirement: TUI omits complete internal image projection placeholders
normal、minimal 及子 Agent TUI SHALL 在共用 assistant 文本入口隐藏整条消息精确等于两种内部图片投影占位句的正文。流式到达的可能前缀 SHALL 暂存至可以判别；前缀分叉或完成时仅是未完成片段 SHALL 原样恢复。隐藏 SHALL 同时适用于 live、deferred/replay、raw 显示和复制的派生正文，不改 canonical replay 的 digest/updates。图片恢复的英文操作行 SHALL 保持原有展示。

#### Scenario: Complete marker arrives in several chunks
- **WHEN** 两种完整占位消息之一经任意 chunk 边界或 deferred 路径到达
- **THEN** 界面不先闪现技术句，完成后显示与复制正文为空，minimal 不提交该句到终端历史。

#### Scenario: Message turns out to be ordinary text
- **WHEN** 已暂存前缀随后分叉、标记后接解释（包括块 finish 后的晚到追加），或结束时只是未完整前缀
- **THEN** 原文完整恢复，不吞字符，不影响 Markdown、用户或工具输出。

#### Scenario: Actual image conversion succeeds
- **WHEN** 图片描述完成
- **THEN** 既有 `Converted 1 image` 等操作行继续显示，内部图片投影状态不增加一条 assistant 对话。

### Requirement: Settings exposes independent subagent permission policy
Settings SHALL expose a persistent Agent-category Subagent permission mode choice with Ask, Auto and Always approve, defaulting to Auto and visible in fullscreen and Minimal. It SHALL reflect `[subagents].permission_mode` independently of the primary permission default and SHALL preserve all three choices even when primary Auto selection is gated off. Changes SHALL use ordered setting persistence and rollback, indicate restart is required, and SHALL NOT change active-session permission or emit session permission notifications.

#### Scenario: Select and reopen child permission policy
- **WHEN** the user selects Ask or Always approve in the subagent permission picker and saves successfully
- **THEN** reopening Settings shows the selected child policy, while the primary default and active-session permissions retain their values.

#### Scenario: Reset and gated primary Auto
- **WHEN** the primary Auto picker gate is off and the user resets the child permission setting
- **THEN** the child setting resets to Auto through its own save path and Auto remains selectable there.

#### Scenario: Sequential writes fail
- **WHEN** multiple child permission selections are queued and their saves fail
- **THEN** earlier failure does not overwrite a newer selection and final failure restores the last confirmed child policy.

### Requirement: Preference rollback uses the displayed effective default
Settings 保存与失败回滚 SHALL 对 show_tips 使用 false、对 auto_update 使用 true 作为未配置时的有效默认值，与菜单读取保持一致。已经成功确认的值 SHALL 在之后保存失败时恢复并正确显示，同值重试 SHALL 仍可保存。

#### Scenario: Show tips reset fails after successful opt in
- **WHEN** show_tips 已成功保存 true，随后重置 false 的保存失败
- **THEN** Settings 恢复显示 true，重新重置仍能发起保存。

#### Scenario: Auto update reset fails after successful opt out
- **WHEN** auto_update 已成功保存 false，随后重置 true 的保存失败
- **THEN** Settings 恢复显示 false，重新重置仍能发起保存。

#### Scenario: First preference write fails
- **WHEN** show_tips 或 auto_update 未配置，首次修改保存失败
- **THEN** 分别恢复显示 false 或 true，再次选择失败的目标值能重新保存。

### Requirement: Failed local input checkpoints release their submitting placeholder

Pager SHALL 在发送前本地 checkpoint 失败时释放该请求仍占有的 submitting 占位与状态查询计时，保留原请求身份、可用图片及草稿，等待显式重试。SHALL NOT 自动派发或生成服务端完成事实，也不得关闭其他请求或已确认运行的前台。

#### Scenario: Image checkpoint fails before dispatch
- **WHEN** 图片提交的本地 checkpoint 失败且前台仍是该请求的 submitting 占位
- **THEN** 页面退出 Sending、停止该占位的 watchdog，恢复完整草稿；显式原样重试使用原身份及图片且可通过既有 RAM-only gate。

#### Scenario: User edits while checkpoint is pending
- **WHEN** checkpoint 失败前用户已输入新草稿
- **THEN** 保留新编辑，将原请求完整保留为需审阅队列项，不自动重发。

#### Scenario: Foreground ownership changes before failure
- **WHEN** checkpoint 失败到达时前台已运行或属于另一个 prompt
- **THEN** 不清除该前台身份、状态或观察计时。

### Requirement: Explicit image submissions do not require text-only draft persistence

Pager SHALL 对携带显式图片附件的普通及 steer 输入在首次发送时保留内存请求身份与附件，并沿正常 ACP 提交路径派发，不以不支持图片的本地文本草稿 checkpoint 为前提。SHALL 展示本地图片草稿无法跨重启恢复的限制，不宣称本地已持久化。图片加载验证、服务端接纳及不明结果的原身份恢复规则继续适用；其他请求的 checkpoint 失败 SHALL NOT 被自动绕过。

#### Scenario: First image prompt submission
- **WHEN** 用户首次发送携带有效显式图片的输入
- **THEN** 正常发送包含原图片字节、正文和 prompt identity 的 ACP 请求，无需因本地草稿不支持图片而再按一次发送。

#### Scenario: First image steering submission
- **WHEN** 用户向既有前台插入携带显式图片的输入
- **THEN** 正常派发 grow/steer，保留目标 turn、interjection identity 与图片，不新增前台回合。

#### Scenario: Image request cannot be delivered
- **WHEN** 图片读取或 ACP 请求失败
- **THEN** 现有失败路径保留可用原图片和身份，允许用户审阅重试，不自动重复发送。

#### Scenario: Text checkpoint fails
- **WHEN** 无显式图片的请求发生本地 checkpoint 错误
- **THEN** 保持原错误恢复流程，本次不派发 ACP 请求；文字图片占位符不授权跳过 gate 或读取文件。

### Requirement: Historical Markdown defers only derived presentation work

Pager SHALL complete every delivered historical assistant/thinking source, including pending normalizer bytes and existing terminal lifecycle/timing, before presenting the completed page as ready. It MAY defer rebuildable final Markdown presentation for offscreen content. Raw and pretty copy, hyperlinks, source maps, diagrams and visible layout SHALL return complete results equivalent to eager finalization before those results are used. Image-reference filesystem observation SHALL remain at the existing message completion boundary. Offscreen estimates SHALL NOT depend on cache warmth; exact viewport layout and source/entry anchors SHALL remain consistent after materialization, resize and raw/pretty changes.

#### Scenario: Offscreen source completes before first drawing
- **WHEN** historical source ends with buffered normalization bytes and its message remains offscreen
- **THEN** source/timing/order are complete within its page, while first pretty copy or drawing materializes the complete final presentation without missing text or stale maps.

#### Scenario: Media and diagram observations survive deferred presentation
- **WHEN** a historical message references an image or contains a Mermaid fence, and image files later change before its first drawing
- **THEN** message-completion image reference discovery/validation retains its existing observation, and Mermaid source/affordance rows match eager output; deferred pure presentation does not postpone filesystem observation.

#### Scenario: Materialization preserves display and source anchors
- **WHEN** a user scrolls to a formerly offscreen historical block, copies it, changes width/raw mode or later receives another chunk
- **THEN** rendered content, links, source maps and logical selection/entry anchors stay equivalent to eager processing; estimates do not change merely because a cache was warmed, and normal input remains governed by runtime readiness.

### Requirement: Descendant restoration reuses only boundary-bound validated facts
Session load MAY reuse root child-ownership facts already validated for the same session and history frontier, and MAY derive descendant ownership and ordered lifecycle/control presentation from the same validated read. Reuse SHALL NOT infer authority from UI rows, cross session/load boundaries or bypass storage identity, validation of referenced records, immediate parent/child canonical Seed/Result link checks, and child ownership checks. Lifecycle presentation SHALL be applied only when its parent session, subagent identity and child session match the canonical owned spawn for that source. Missing reuse data SHALL NOT establish an empty verified tree. Restoration SHALL preserve source-local replay identities, child identity/CWD/worktree/control semantics, history order and independent runtime readiness. Repeating forced restoration SHALL NOT add duplicate task rows for valid lifecycle facts that lack eventId. Restoration remains a presentation projection and SHALL NOT grant child execution or resume authority.

#### Scenario: Root history is reused at its captured frontier
- **WHEN** a successful load supplies validated ownership facts for its exact root session and emitted history frontier
- **THEN** descendant restoration uses those facts without rereading the root, and later appends cannot enter that earlier boundary or be confused with an empty result

#### Scenario: Descendant ownership and control share one read
- **WHEN** recovery visits a valid child parent containing nested lifecycle facts
- **THEN** one complete validated read supplies ownership/enrichment and the ordered source-local projection, preserving identity and preventing duplicate live/replay rows

#### Scenario: Indexed child replay avoids folding unrelated closed domain history
- **WHEN** descendant restoration reads a child with a valid published working index and closed unrelated domain history
- **THEN** the child Seed, Result, and canonical lifecycle are resolved at the captured index frontier, while indexed and suffix lifecycle presentation remains complete and ordered; an active writer or unavailable index uses the existing fully validated fallback

#### Scenario: Archived child lifecycle presentation uses exact references
- **WHEN** descendant restoration reads an indexed child with archived lifecycle presentation and unrelated closed history
- **THEN** it resolves the complete ordered child lifecycle from exact references without materializing unrelated history bodies; Seed/Result ownership stays validated, an active writer or unavailable index uses the dense fallback, and full-history reads retain their complete projection

#### Scenario: A root history page ends on a child terminal
- **WHEN** a bounded root history page contains SubagentFinished but the canonical SubagentSpawned row is before that page
- **THEN** the load supplies exact canonical spawn metadata for that visible child at the captured frontier without inserting a duplicate Spawned row
- **AND** Pager creates the child view from that exact metadata, retains the terminal presentation as the sole lifecycle block, and queues no other settled child

#### Scenario: Descendant history reads run after readiness
- **WHEN** Pager has finalized a root load and is reading descendant histories, including a dense fallback for an active writer or unavailable index
- **THEN** disk reads and descendant traversal run off the reducer path; root input admission remains governed by runtime readiness, and only the latest result for the same agent, session binding and exact child membership is applied in parent-to-child source order

#### Scenario: An indexed root replays a settled direct child
- **WHEN** a child in the emitted root history page is no longer in the executable checkpoint
- **THEN** the server resolves the exact canonical spawn and terminal for that visible child at the captured load boundary. No other settled child is read to provide that page's ownership.

#### Scenario: Lifecycle presentation disagrees with canonical child ownership
- **WHEN** a descendant replay record names a different parent, subagent identity or child session than the validated canonical spawn
- **THEN** Pager does not project that lifecycle row or traverse the mismatched child, while unrelated valid child presentation remains available

#### Scenario: Forced restoration repeats an ID-less lifecycle record
- **WHEN** Pager restores the same canonical child lifecycle more than once and the replayed Spawned record has no eventId
- **THEN** the existing Started row is reused and no duplicate task row is added

#### Scenario: Reuse is absent, stale or foreign
- **WHEN** ownership data belongs to another session/load boundary, is malformed, or a required child read/link is missing or conflicting
- **THEN** recovery does not accept that data as ownership authority or a verified empty tree; it validates through the existing fallback or rejects the affected recovery without fabricating success or releasing input before required execution dependencies and checks finish

#### Scenario: Optional ownership exceeds the response budget
- **WHEN** the root ownership projection would exceed the bounded optional response payload
- **THEN** the server omits the whole optimization and restoration uses the independently validated fallback, without truncating ownership into an incomplete or empty verified tree

### Requirement: Busy Sampling control terminals release matching model projections

Pager SHALL update the owning session's visible model and reasoning effort from an authoritative `ModelChanged` that was parked behind a local Sampling intent once that intent's matching terminal control state resolves. The update SHALL remain independent of other pending control domains and SHALL preserve the Shell's step boundary and terminal notice semantics.

#### Scenario: Effort changes while the session is busy

- **WHEN** a running session receives `ModelChanged` for a new effort before the matching effort-only Sampling control reaches its applied terminal state
- **THEN** Pager displays the new effort after that terminal state without requiring another user action or turn completion

#### Scenario: Another control is still pending

- **WHEN** the matching Sampling terminal resolves while an Agent or Behavior control remains pending
- **THEN** Pager applies the parked Sampling projection without waiting for that other control

#### Scenario: Unmatched terminal cannot release the pending intent

- **WHEN** a terminal receipt does not match the currently pending Sampling intent
- **THEN** Pager keeps that intent and its parked authoritative model projection pending

### Requirement: Fullscreen side-question answers use a large popup

In the fullscreen TUI, an active `/btw` request SHALL display its question, loading, answer, or error in a popup sized like the fullscreen Plan preview instead of reserving a short inline transcript strip. The popup SHALL keep answer Markdown, links, text selection, scrolling and the existing dismissal behavior. Covered transcript controls and links SHALL NOT receive popup clicks. The normal prompt SHALL remain usable.

#### Scenario: A long answer arrives

- **WHEN** `/btw` returns a long Markdown answer in the fullscreen TUI
- **THEN** the answer appears in a large popup with a scrollable body and the transcript does not lose rows to an inline panel.

#### Scenario: An answer is dismissed and revisited

- **WHEN** the user dismisses a completed `/btw` popup and double-clicks its saved transcript row
- **THEN** the full answer opens in a read-only popup of the same size, with the original question and Markdown content available.

#### Scenario: A popup covers a transcript link or control

- **WHEN** the user clicks within the `/btw` popup over an underlying transcript target
- **THEN** only the popup target handles the click.

### Requirement: Done Goal details expose the archived completion report

Pager SHALL 通过现有状态栏 `Goal: Done` 点击入口，在 Goal 详情中显示归档的完整完成报告与原目标，并允许滚动查看长报告。报告 SHALL 在用量前展示。实时通知、恢复与只读回放 SHALL 保留报告原文，历史 Complete 没有报告时 SHALL 明确显示未归档，而不是推测完成原因。

#### Scenario: Open Done Goal
- **WHEN** 用户点击有完成报告的 `Goal: Done`
- **THEN** 打开既有 Goal 详情并可查看完整报告、原目标与用量，长报告可通过既有键盘和滚轮操作浏览。

#### Scenario: Restore completed Goal
- **WHEN** 已完成 Goal 被恢复或只读回放
- **THEN** 详情保留归档原文，不重新生成报告或发起 Goal 工作。

#### Scenario: Workflow history coexists with Done Goal
- **WHEN** 会话仍保留 Workflow 历史，用户点击当前 `Goal: Done`
- **THEN** 打开 Goal 报告详情，Workflow 历史不得截走该入口。

#### Scenario: Historical report is absent
- **WHEN** 用户查看没有已归档报告的历史 Complete Goal
- **THEN** 详情明确说明该 Goal 没有归档的完成报告。

实施入口：`shell/src/session/goal_notification.rs`、`shell/src/session/history/grow_facts.rs`、`pager/src/app/acp_handler/session_notification.rs`、`pager/src/views/goal_detail.rs`。

### Requirement: Continuous tool and Thought activity forms a stable group

终端 SHALL 将连续工具调用与 Thought 按原始时序呈现为可折叠活动组。组边界 SHALL 由对话、Skill 或独立交互记录决定；附着在工具成员上的待响应或 Hook 状态只改变可见性；工具类型、运行或终态、成员展开状态 SHALL NOT 拆分该组。Skill SHALL 保留独立行，并隔开其前后的活动组。纯 Thought 段 SHALL NOT 伪造成工具组；单次工具调用 MAY 保留现有单项动作呈现。真实工具类型 SHALL 来自工具的结构化身份，而非描述推断。失败工具 SHALL 保留在组内并可检查。

#### Scenario: Interleaved tools and Thought remain together
- **WHEN** 一段连续活动包含 Thought、不同类型的工具调用及其状态更新
- **THEN** 它们属于同一活动组，按原始事件时序展示；工具种类变化和运行转终态均不拆组或重排成员。

#### Scenario: Leading or trailing Thought retains the activity identity
- **WHEN** 工具活动以 Thought 开始或结束，且 Thought 正在流式更新、完成或因 `show_thinking_blocks` 被隐藏
- **THEN** Thought 仍保留在原始时序位置，组首 `EntryId` 与展开状态保持稳定；隐藏 Thought 正文不隐藏组摘要及其展开入口。

#### Scenario: Conversation, Skill, or standalone interaction separates activity
- **WHEN** 连续活动之间出现新的对话、独立 Skill 行或独立交互边界
- **THEN** 边界两侧的工具与 Thought 不合并，Skill 仍以独立行及既有身份和结果呈现。

#### Scenario: Thought-only activity has no tool group
- **WHEN** 连续活动只有 Thought 成员而没有工具调用
- **THEN** 按 Thought 的既有显示语义呈现，不显示虚构的工具组或工具数量。

#### Scenario: Group summary counts the whole group
- **WHEN** 活动组折叠，且组成员有一部分被折叠规则隐藏
- **THEN** 摘要仍覆盖整组成员；工具数量只计算真实工具调用，Thought 不计为工具。

#### Scenario: Failed tool remains inspectable
- **WHEN** 活动组内的工具调用失败
- **THEN** 失败状态和可检查内容仍属于原组，不被摘要、折叠或分组更新丢弃。

### Requirement: Activity group folding preserves active and manually revealed content

在 `show_thinking_blocks` 允许显示的前提下，折叠的活动组 SHALL 隐藏已完成 Thought，并保留活跃 Thought/工具预览、用户手动展开的成员、待用户响应内容及 Hook 信息。展开活动组 SHALL 按原始时序显示全部成员，并允许查看单项正文。`show_thinking_blocks` SHALL 保持其既有 Thought 显示语义；组聚合 SHALL NOT 使 Thought 绕过该语义。活动组经 dense truncation 后 SHALL NOT 再按组内成员被二次裁剪。

#### Scenario: Folded group retains active and explicitly revealed items
- **WHEN** 组处于折叠状态，组内存在活跃成员、用户手动展开的成员，或待响应/Hook 信息
- **THEN** 对应预览、显式展开成员和交互信息仍可见，已完成且未显式展开的 Thought 正文按折叠规则隐藏。

#### Scenario: Expanded group exposes ordered members and individual bodies
- **WHEN** 用户展开一个活动组并打开某一成员正文
- **THEN** 所有成员按原始事件顺序呈现，且该成员正文可查看，不改变其他成员的顺序或身份。

#### Scenario: Thinking blocks remain disabled or enabled as configured
- **WHEN** `show_thinking_blocks` 禁用或启用 Thought 显示
- **THEN** 活动分组沿用相同隐藏/显示语义；启用时展开组可查看完整 Thought 内容，切换 Thought 可见性不清除活动组的手动展开状态。

#### Scenario: Dense layout truncation encounters a grouped activity
- **WHEN** dense layout 对包含多个工具与 Thought 的活动组应用裁剪
- **THEN** 活动组不会在聚合后再被按成员二次裁剪，组摘要和适用的活跃预览仍可见。

### Requirement: Live activity updates and replay preserve grouping and user expansion

live 与 replay SHALL 基于相同事件序列得出一致的活动分组、原始顺序和组摘要。启用活动聚合时，手动展开工具或 Thought SHALL 不依赖另行开启 `respect_manual_folds`。流式追加、成员完成、工具类型细化及布局 resize SHALL 稳定保留组和成员的手动展开状态，不得因更新而重排成员、拆分组或收起用户已展开的内容。

#### Scenario: Live append and completion retain an expanded group
- **WHEN** 用户展开活动组后有 Thought/工具事件追加或成员从运行变为终态
- **THEN** 新成员按原序加入，原组和用户展开状态保持不变。

#### Scenario: Tool identity is refined after its description arrives
- **WHEN** 工具成员的结构化类型在后续更新中细化
- **THEN** 只更新该成员的真实工具身份，不改变组边界、工具调用身份、顺序或展开状态。

#### Scenario: Layout resize and replay agree with live presentation
- **WHEN** 活动组发生布局 resize，或同一事件序列通过 replay 呈现
- **THEN** resize 不改变分组和手动展开状态；replay 得到与 live 一致的成员顺序、分组和摘要。

### Requirement: Turn termination clears foreground compaction feedback
Pager SHALL clear foreground compaction live feedback when its turn terminates, in addition to normal compaction terminal handling. Unrelated feedback SHALL remain governed by its own lifecycle.

#### Scenario: Turn fails after compaction started
- **WHEN** a turn terminates while foreground compaction feedback is still displayed
- **THEN** the session is idle without stale Compacting feedback and later terminal notifications do not reopen the activity.

### Requirement: Restored usage remains consistent through resume presentation
冷恢复后的 usage SHALL 从已持久化账本到恢复快照、Pager 累计状态和 usage 分段展示保持一致；旧快照不得回退已展示的消费、完整性、缓存覆盖或恢复分段。

#### Scenario: Durable ledger reaches the resumed client
- **WHEN** 含多次调用、缓存字段可用性、未知消费与 resume segments 的账本恢复，并发送正常恢复快照
- **THEN** Pager 状态和 usage lifetime/segments 与该恢复账本一致，不将当前上下文压力当累计消费。

#### Scenario: An earlier snapshot arrives after the restored snapshot
- **WHEN** 新恢复快照已接纳，来自同一会话的早期延迟 usage 快照随后到达
- **THEN** 不回退累计消费、缓存覆盖或恢复分段，也不把已知不完整状态伪造成完整。

### Requirement: Pager precise navigation follows visible sticky geometry
Pager scrollback entry-top and center navigation SHALL account for sticky prompt rows only when the renderer displays sticky headers: sticky headers are enabled and compact prompt mode is off.

#### Scenario: Top navigation with sticky headers disabled
- **WHEN** Pager navigates an entry to the viewport top while sticky headers are disabled
- **THEN** the entry is positioned at the viewport top without reserving sticky-header rows

#### Scenario: Center navigation with sticky headers disabled
- **WHEN** Pager centers an entry while sticky headers are disabled
- **THEN** the entry is centered against the full viewport without reserving sticky-header rows

#### Scenario: Precise navigation with visible sticky headers
- **WHEN** Pager navigates an entry with sticky headers enabled and compact prompt mode off
- **THEN** top navigation places it at the sticky content area's top and center navigation accounts for the displayed header

#### Scenario: Precise navigation with compact prompts
- **WHEN** Pager navigates an entry while compact prompt mode is active
- **THEN** top and center navigation use the full viewport because the renderer displays no sticky header

### Requirement: Ready ACP service is not blocked by watcher registration

After a leader publishes readiness, ACP initialization SHALL be able to progress while filesystem watcher registration is pending. Watcher registration SHALL run outside the LocalSet executor. While registration is pending, its Tokio blocking task SHALL own the eventual watcher result. If shutdown begins first, the LocalSet SHALL stop awaiting registration promptly; the blocking task SHALL drop any watcher it later constructs when the OS call returns. The OS registration call itself is not cancellable, so this behavior does not bound blocking-worker or Tokio-runtime shutdown time.

#### Scenario: ACP initialization overlaps slow watcher registration

- **WHEN** the leader is ready and config or skills watch registration has not completed
- **THEN** the ACP agent and bridges continue to make progress while registration runs on the blocking pool

#### Scenario: Shutdown arrives during watcher registration

- **WHEN** leader cancellation arrives before a blocking watcher constructor returns
- **THEN** LocalSet startup returns without waiting for the constructor, while its blocking task retains ownership and drops any returned watcher when registration returns

#### Scenario: SessionActor starts while project discovery registration is pending

- **WHEN** a new SessionActor is spawned and its project discovery watcher is still registering filesystem watches
- **THEN** the actor continues initialization and processes its install-coordination command while registration runs outside the LocalSet; the blocking owner retains the watcher, performs later native refreshes, and drops it when session cancellation is observed

#### Scenario: Session runtime shuts down while project watcher registration is blocked

- **WHEN** a session's native project-discovery registration is blocked and session teardown has received its persistence writer acknowledgement
- **THEN** the dedicated session runtime and writer close without waiting for the native call; the host runtime retains the blocking worker and watcher owner until the call returns, then drops the watcher on that host blocking worker

#### Scenario: Host runtime shuts down while the project watcher is idle

- **WHEN** the host runtime begins shutdown while the native watcher worker is waiting for a change and the session observer has not been cancelled
- **THEN** a host-runtime guardian is dropped and cancels the native worker; the worker drops its watcher on its blocking thread and the session observer can finish without requiring another filesystem event

#### Scenario: Stdio agent finishes before skills registration

- **WHEN** the stdio agent I/O task completes while skills watcher registration remains blocked
- **THEN** the LocalSet returns the agent outcome promptly, while the blocking task retains ownership and drops any eventual watcher when registration returns

#### Scenario: In-process Pager gateway starts before watcher registration

- **WHEN** config or skills watcher registration is still pending in the in-process Pager worker
- **THEN** the ACP gateway is already polling and can initialize or serve sessions; config cwd path updates remain queued until the config watcher is ready

#### Scenario: Sessions arrive during in-process config watcher registration

- **WHEN** a session is created or a global/project MCP config changes before the in-process worker finishes registering its watchers
- **THEN** once the config watcher is ready and queued cwd interests are established, one all-session reload is queued through the live config consumer to reconcile each active session from its current effective config and auxiliary tool policy, preserving per-project scope and existing MCP connections for identical config

#### Scenario: Skills registration is blocked while config changes

- **WHEN** the config watcher is ready, skills watcher registration remains blocked, and global or project MCP configuration changes
- **THEN** the live config consumer applies the change without waiting for skills registration

#### Scenario: In-process worker terminates during watcher startup

- **WHEN** cancellation, a watcher registration error, or gateway completion ends the in-process worker after gateway polling starts
- **THEN** the worker flushes live session actors before returning, and any still-running blocking registration task retains and drops its eventual watcher result when the OS call returns

Dynamic session watch registration and release SHALL also execute outside the LocalSet, under one ordered blocking owner that retains and finally drops the watcher. LocalSet cancellation SHALL stop awaiting that owner promptly without claiming the native operation was cancelled. Closing the dynamic update channel SHALL NOT revoke independent global watches. Existing startup reconciliation SHALL wait for the initially queued cwd interests to be established.

#### Scenario: Dynamic registration overlaps protocol work
- **WHEN** a native watch or unwatch for a session path is blocked
- **THEN** unrelated ACP work continues, the update order remains intact and cancellation does not transfer native Drop back to the LocalSet.

#### Scenario: Dynamic update sender is closed
- **WHEN** no further session path updates can arrive while the runtime remains active
- **THEN** independent global and explicit watches remain owned until runtime cancellation.

### Requirement: Cancellation markers do not infer the actor
Pager 的共用取消标记 SHALL 显示中性的 `Turn cancelled` 及耗时，不根据 `cancelled` stop reason 或本地 cancelling 状态声称用户发起了取消。

#### Scenario: Host cancellation is presented
- **WHEN** RPC 或 durable terminal 带来 cancelled 终态，而展示事件没有操作者来源
- **THEN** 取消标记不含 `by user`，两路先后到达仍只显示一次终态。

#### Scenario: Explicit user cancellation is presented
- **WHEN** 用户取消的回合完成正常终态结算
- **THEN** 继续显示同一中性取消标记，输入恢复、队列处理和终态去重保持原规则。

### Requirement: Automatic updates default to enabled and announce availability
在既有自动更新准入条件满足且版本缓存需要刷新时，自动更新入口 SHALL 将未配置的 `[cli].auto_update` 视为 true，检查并按现有版本策略执行更新。显式 false SHALL 关闭这些入口的检查与下载。TUI 检测到可更新目标后 SHALL 提示目标版本与重启操作；完整模式使用即时 toast 并保留欢迎页提示，minimal 使用既有 scrollback notice。

#### Scenario: No preference configured
- **WHEN** auto_update 未配置且通过既有准入条件，缓存需要刷新
- **THEN** 自动更新入口继续检查；发现需更新目标时按现有路径自动下载并交付更新结果。

#### Scenario: Explicit opt out
- **WHEN** auto_update 显式配置为 false
- **THEN** 自动更新入口不检查版本、不启动下载，也不生成更新可用提示。

#### Scenario: Update detected after entering a full TUI session
- **WHEN** 完整 TUI 的后台检查交付更新可用结果
- **THEN** 显示包含目标版本及重启提示的即时 toast，并保留 pending update 供欢迎页使用。

#### Scenario: Minimal update notice
- **WHEN** minimal TUI 的后台检查交付更新可用结果
- **THEN** 在当前会话 scrollback 显示目标版本及重启提示。

#### Scenario: No actionable update
- **WHEN** 缓存仍新鲜、没有可更新目标、检查失败或版本策略不允许更新
- **THEN** 不生成更新可用提示，沿用既有缓存和失败处理。

### Requirement: Accepted Plan decisions release confirmation UI without polling
Plan 决定的 Control durable ACK 成功后，Shell SHALL 通过既有模式更新交付本次决定回执。Pager SHALL 按 session/binding、submission、decision identity、action 和 feedback 精确核对后释放对应确认界面。早到状态查询的 unconfirmed SHALL NOT 使后续已接纳决定永久停留在 check confirmation；普通 phase 更新或写入失败 SHALL NOT 被当作确认。

#### Scenario: Status query overtakes decision acceptance
- **WHEN** 客户端首次状态查询返回 unconfirmed，而后端随后持久接纳该决定
- **THEN** 对应回执使客户端自动结束该确认界面，无需用户按键查询或新增轮询。

#### Scenario: Durable admission fails
- **WHEN** 决定的 Control 写入未获成功 ACK
- **THEN** 不发布已接纳回执，客户端保留决定与反馈等待核对，不宣称成功。

#### Scenario: Receipt does not match the pending decision
- **WHEN** 回执的 session/binding、submission、decision、action 或 feedback 与待确认决定不同
- **THEN** 回执不能关闭或清除当前审批与批注。

#### Scenario: New submission supersedes an old confirmation view
- **WHEN** 新权威审批替换旧提交，旧决定仍在客户端等待确认
- **THEN** 新审批可以正常批注和要求修改，不被旧 pending 锁住；旧批注保留原提交身份，迟到旧回执不关闭新审批。

#### Scenario: Same submission is presented again
- **WHEN** 未确认决定对应的同一提交再次显示
- **THEN** 原决定仍保持确认中，不能因重绘或重发而重复提交冲突决定。

### Requirement: Plan actions remain discoverable across layout and focus changes
Plan 审批与预览 SHALL 根据实际可用宽度排列操作提示与点击区域，内容 viewport SHALL 扣除真实操作栏高度。只要窗口仍可显示计划详情，不能仅因单行宽度不足就隐藏整排操作。收起、Preview、Prompt、Commenting 和 pending confirmation 的提示 SHALL 对应真实可用按键；Fullscreen 和 Minimal SHALL 不把空 Enter 描述为批准，不把放弃描述为继续计划。

#### Scenario: Approval with comments in a narrow terminal
- **WHEN** 审批窗口包含批注，终端宽度不足以把所有动作放在一行
- **THEN** 动作换行显示，批准、要求修改等关键动作保留可见及正确点击区域，计划内容不被 footer 覆盖。

#### Scenario: Collapse and reopen approval
- **WHEN** 用户收起待审批计划后操作输入框或重新打开预览
- **THEN** 显示与当前路由一致的修订/重开提示，不虚构可用按键，不批准或放弃计划。

#### Scenario: Minimal revision prompt and pending decision
- **WHEN** Minimal 中修订输入为空，或决定正在等待确认
- **THEN** 空 Enter 不能被提示为批准；pending 界面只展示实际可用的核对/收起操作，不展示可再次批准或修订。

#### Scenario: Minimal ordinary and retained Plan preview
- **WHEN** Minimal 用户打开普通计划或 retained candidate 的详情
- **THEN** 实际接收输入的计划预览可见，retained candidate 的 Review 入口可见且可用，收起后恢复正常输入。

#### Scenario: Minimal line comment editing
- **WHEN** Minimal 用户进入计划行内批注编辑
- **THEN** 编辑框与输入内容可见，Enter 保存批注，Esc 取消本次编辑并保留此前修订草稿。

### Requirement: Casual Plan comments disclose ordinary prompt delivery
不存在 live approval 时，计划预览发送批注 SHALL 明确这是普通消息，正在执行时遵守普通输入排队规则；界面 SHALL NOT 将它描述成已接纳的审批修订。保留计划仍使用 Review 入口进入正式审批，批注继续按提交身份绑定。

#### Scenario: Send comments from an ordinary preview
- **WHEN** 用户从普通计划预览发送批注
- **THEN** 提示说明普通消息发送或排队，不宣称计划已进入修订或决定已接纳。

### Requirement: Deferred child history precedes resumed live presentation

After a root session resume, Pager SHALL restore a deferred child's existing transcript before applying its first live transcript update or terminal presentation. A live Thinking, assistant message, tool record or completion footer SHALL NOT prevent later access to the child's task prompt and previous execution records. Replay and control-only restoration SHALL retain deferred loading, and already-restored children SHALL NOT replay their history again while that transcript remains resident.

#### Scenario: Live child output arrives before first open
- **WHEN** a child has deferred history after root resume and its live Thinking, assistant or tool output arrives before the user opens it
- **THEN** its task prompt and previous execution records precede the new output, and reopening shows each record once.

#### Scenario: Child finishes before first open
- **WHEN** a deferred child receives a live child terminal or turn-completed notification before first open
- **THEN** existing history is restored before terminal presentation, with no missing prompt or execution records and no repeated completion footer on open.

#### Scenario: Only restoration facts arrive
- **WHEN** root replay and child control restoration complete without child live transcript updates
- **THEN** child transcript loading remains deferred until first open.

### Requirement: Session command prefixes survive dashboard attachment

Pager SHALL route the first Ctrl+X to the session command prefix in ordinary, Dashboard-attached and child details, and in the Dashboard list for its explicitly selected target. Supported model, Agent, effort, permission and Behavior continuations SHALL retain availability and exact target identity. Opening the prefix SHALL NOT cancel execution or arm closure/deletion. A repeated prefix SHALL only stop work on the explicit session target; idle state SHALL NOT upgrade this action to close or permanent deletion. Children SHALL NOT stop or close their parent. Visible hints SHALL describe the actual target and action.

#### Scenario: Configure an attached root
- **WHEN** the user presses Ctrl+X followed by a supported configuration letter in ordinary/attached detail or the Dashboard list with a local selected session
- **THEN** the selector targets that session without changing next-session defaults, cancellation or draft insertion.

#### Scenario: Repeat the prefix to stop or close
- **WHEN** the prefix is repeated on a busy or idle target
- **THEN** busy work uses the existing stop path and idle state never triggers close/delete; closing requires the separate explicit C command and runtime acknowledgement.

#### Scenario: Child configuration
- **WHEN** the target is a child or no configurable local session is selected
- **THEN** the child retains its own scope, or the unavailable operation is explained without applying it to a parent/new-session default.

#### Scenario: Prefix expires or is cancelled
- **WHEN** the prefix expires, is cancelled or completed by another command
- **THEN** it cannot authorize a later stop/close/delete and the next prefix starts a fresh window.

### Requirement: Dashboard stop covers the selected session activity

A confirmed Dashboard Stop session work action on a busy local root SHALL target the activity that makes that row busy, including a foreground-idle root with running ordinary children, an active Goal or a manageable active Workflow. It SHALL cancel ordinary children through the existing session cancellation path, pause an active Goal, and stop active manageable Workflows through their existing host control keyed by run identity. It SHALL preserve unrelated roots and drafts, SHALL NOT enter control text into the model prompt queue, and SHALL wait for authoritative activity updates before allowing deletion. Unavailable controls SHALL NOT be reported as successfully stopped.

#### Scenario: Only background children remain
- **WHEN** the selected root foreground is idle but ordinary children are running and the user confirms Stop session work
- **THEN** the existing cancellation path targets that root and its ordinary children, without arming deletion.

#### Scenario: Active Goal at an idle boundary
- **WHEN** only the selected root's Goal keeps the row Working
- **THEN** the stop action sends its existing pause control and retains the row until authoritative state changes.

#### Scenario: Workflow owns the background work
- **WHEN** a selected root has an active manageable Workflow and an idle foreground
- **THEN** the stop action stops that exact run through host control, preserving the composer and unrelated runs in other roots.

#### Scenario: Work has not settled yet
- **WHEN** cancellation or pause/stop has been requested but the row remains Working
- **THEN** repeated stop cannot confirm deletion or manufacture an idle state.

### Requirement: Session close retires runtime before its local view

Confirmed close of a bound session SHALL use the existing terminal session-close control and retire its local view only after successful acknowledgement. Closing SHALL retain the saved history and checkpoint the latest local draft through the existing draft owner. Failure SHALL retain the target identity and an actionable retry without claiming success. Async results SHALL apply only to the requesting AgentId, session identity and binding epoch. The final local session SHALL be closable with Dashboard or Welcome as the remaining surface. A busy detail SHALL stop its foreground or background activity before closing; an in-flight startup SHALL retain its original owner until its identity is known.

#### Scenario: Close the last idle session
- **WHEN** the user confirms closing the only local bound session
- **THEN** the existing runtime close is requested, the local view remains until confirmation, and success leaves Dashboard or Welcome without deleting history.

#### Scenario: Closure is not confirmed
- **WHEN** the runtime close fails or its transport response is unavailable
- **THEN** the page retains its original identity and closing state for an explicit retry; no successful close is shown.

#### Scenario: Late response belongs to a replaced binding
- **WHEN** a close response arrives after the view has rebound to another session or binding epoch
- **THEN** it cannot remove or change the replacement view.

#### Scenario: Background work is still active
- **WHEN** an idle foreground still owns running children, Goal or Workflow work
- **THEN** the confirmed detail stop uses the existing activity controls and does not drop its view as if work had settled.

### Requirement: Exit suspension uses runtime ownership rather than visible pages

Pager SHALL ask the runtime to confirm suspension before exit even when Welcome or only viewer pages remain. A startup without confirmed session identity SHALL retain its owner and show an actionable unconfirmed exit. A leader SHALL derive and overwrite the requesting connection's scope from its existing session drivers; one client's exit SHALL NOT suspend another client's roots or reuse another client's pending exit. Standalone process exit SHALL cover all its roots. Confirmation SHALL cover a concurrently closing root's writer through the existing lifecycle transaction even if the writer is still retiring after five seconds. Global Quit input SHALL cancel any interrupted command prefix. Pending exit SHALL block new user admission while retaining resize and explicit force quit; startup replay SHALL NOT swallow those actions. Leader startup requests SHALL settle registration before that connection can confirm exit.

#### Scenario: Visible pages do not establish runtime emptiness
- **WHEN** Quit is confirmed from Welcome or a viewer-only surface
- **THEN** runtime confirmation is requested before Quit; local view flags cannot skip it.

#### Scenario: Startup identity is not known yet
- **WHEN** Quit is confirmed while session creation or fork/load startup has no confirmed identity
- **THEN** the startup owner remains and exit is unconfirmed with an explicit retry; the process does not exit as if no runtime existed.

#### Scenario: Two clients request exit
- **WHEN** clients with distinct driver roots request exit, including overlapping in-flight requests
- **THEN** each request covers only its authoritative scope and has its own pending owner; forged client scope is overwritten by the leader.

#### Scenario: Runtime close is draining
- **WHEN** a root has left the resident map but its close still owns a writer
- **THEN** exit cannot succeed until the existing lifecycle transaction proves that writer has settled, and failure retains the existing retry/force flow.

#### Scenario: Quit interrupts a command prefix
- **WHEN** the user opens Ctrl+X guidance and then presses global Quit
- **THEN** the old prefix cannot make a later Ctrl+X confirm closing the session.

#### Scenario: A host notification turn changes the viewer projection
- **WHEN** a locally owned parent receives a child completion and its host-started Turn is projected as a viewer while another child remains active, then the user confirms Quit with two Ctrl+D presses
- **THEN** the first press preserves work, the second requests runtime tree suspension, and Quit is emitted only after the required durable boundary and writer retirement; the viewer projection never skips suspension or authorizes child cancellation.

### Requirement: Session deletion reconciles runtime and local views on every outcome

Delete SHALL preflight canonical eligibility inside the existing session lifecycle transaction before retiring a resident runtime, then revalidate under the existing writer/quarantine transaction. A predictable refusal SHALL preserve the runtime. Errors SHALL distinguish a preserved binding from one invalidated by teardown; absence of a trustworthy response SHALL remain unknown. Pager SHALL retain the original binding only when preservation is confirmed; invalidated/unknown outcomes SHALL release that stale binding while retaining undeleted history and recoverable drafts, so explicit resume performs a real load. Success SHALL require an affirmative server acknowledgement and retire matching local views for every after policy, including Stay. Unrelated views, drafts and picker state SHALL be preserved; navigation SHALL never remain on a removed view. Frontend delete SHALL NOT issue independent cancellation before backend preflight.

#### Scenario: Predictable deletion refusal
- **WHEN** canonical references or invalid target evidence reject preflight
- **THEN** no Cancel/Shutdown is issued and the original bound runtime remains usable with the refusal visible.

#### Scenario: New facts cause refusal after teardown
- **WHEN** facts committed during shutdown make final deletion ineligible
- **THEN** history remains, the response identifies binding invalidation, and Pager permits explicit resume rather than focusing the old dead binding.

#### Scenario: Delete transport outcome is unknown
- **WHEN** delete has no trustworthy acknowledgement or preservation fact
- **THEN** Pager does not claim deletion or keep presenting the old binding as live; it preserves recoverable local content and can reconcile through resume.

#### Scenario: Stay deletion matches a local view
- **WHEN** successful after=Stay deletion targets a locally open session
- **THEN** matching views retire, unrelated active views and picker state remain, and an active deleted view gets a valid remaining surface.

#### Scenario: Deletion response arrives after replacement
- **WHEN** a deletion response arrives after the original AgentId/binding epoch has been replaced, including a fresh binding to the same logical session id
- **THEN** that response cannot retire the replacement page or unregister its active identity.

### Requirement: Failed fork startup has a recoverable local destination

Initial fork failure SHALL retire an unbound empty placeholder and return to its surviving source only when that failed page is still foreground, preserving Dashboard attachment when applicable. A background failure SHALL NOT steal focus. Unsubmitted directives or drafts SHALL remain recoverable in an explicitly failed, closable draft view after startup/loading state clears. A late initial failure SHALL NOT overwrite a bound session. Worktree-fork startup failure SHALL use the same ownership rules. Failure cleanup SHALL NOT delete source history or assume an unacknowledged copy was never committed. Parent presentation SHALL distinguish a fork request from confirmed completion.

#### Scenario: Empty fork request fails
- **WHEN** an initial unbound fork fails without unsubmitted input
- **THEN** its placeholder retires and the foreground returns to the surviving source or a valid remaining surface.

#### Scenario: Unsent directive exists
- **WHEN** a failed fork owns an unsubmitted directive or draft
- **THEN** that content is retained without automatic execution, loading flags clear, and the failed draft can be closed through the normal draft checkpoint boundary.

#### Scenario: Failure is late
- **WHEN** the user is on another page or the original view has acquired a real binding
- **THEN** an empty background placeholder may retire without moving focus, and a bound replacement is preserved.

#### Scenario: Failed draft is removed from Dashboard
- **WHEN** a settled failed draft has no session id and its Dashboard removal is confirmed
- **THEN** the local view retires through draft checkpointing without sending a storage deletion.

### Requirement: Loading history preserves session navigation

While runtime load is incomplete, Pager SHALL keep registered Dashboard navigation and previous/next session actions available, including attached frame navigation clicks. Navigation SHALL retain the loading owner without admitting editing, prompts, or session control commands before runtime readiness. Completion SHALL update its own page; failure of a temporary load page SHALL retire that owner through draft checkpointing and apply its original return surface only if still foreground.

#### Scenario: Navigate while a session loads
- **WHEN** a loading session receives registered Dashboard/previous/next navigation or an attached frame navigation click
- **THEN** navigation proceeds while replay and its draft remain owned by the original page.

#### Scenario: Background load fails
- **WHEN** the user has navigated elsewhere before a temporary load page fails
- **THEN** the failed page retires without moving the current focus or discarding its retained draft.

#### Scenario: Ordinary input during replay
- **WHEN** text, paste, prompt submission, or Ctrl+X session commands arrive before runtime readiness
- **THEN** no input is admitted and the draft is unchanged. Older history pages arriving after runtime readiness do not suspend ordinary input.

### Requirement: Fork startup failure retains request identity after its source view closes

Retiring a source view SHALL NOT reclassify an in-flight fork as ordinary session creation. Initial startup failure SHALL retain the fork request's unsubmitted input using its existing pending fork identity even when its local source reference no longer exists. A bound replacement SHALL remain protected from initial failure.

#### Scenario: Source closes before worktree fork failure
- **WHEN** the source page closes before its unbound worktree fork reports startup failure
- **THEN** the directive is retained in the failed draft without automatic execution or source resurrection.

#### Scenario: Copy succeeds but initial replay fails
- **WHEN** a copied fork fails its initial history load before submitting its directive
- **THEN** its unsent content remains in a failed draft and cleanup does not delete the durable copy.

### Requirement: Session editing is independent of Dashboard entry

Ordinary and Dashboard-opened session details SHALL use the same AgentView editing, pane navigation, prompt paging and local interaction rules. Dashboard metadata SHALL affect only explicit navigation/chrome. Dashboard SHALL NOT add Esc/Left/q backout ahead of the normal session handler. Minimal mode retains its actual capability limits.

#### Scenario: Open the same session through Dashboard
- **WHEN** an ordinary or Dashboard-opened session receives editing, paging, Esc/Left or interaction input
- **THEN** the same session/child owner and normal behavior apply without changing or discarding its draft.

### Requirement: Dashboard overview does not own implicit reply input

Dashboard selection SHALL drive read-only preview without retargeting an editable reply or answering interactions. Opening/replying/handling pending work SHALL enter the existing session-owned view. New session input SHALL remain explicitly labelled and independent of row selection. Search query and new-session draft SHALL have separate ownership, preserving text, undo and attachments when entering/leaving search. Single-click selection SHALL preview only; Enter or a double click in the list SHALL open details. While the new-session composer owns focus, an empty draft SHALL NOT redirect Enter or arrow input to the selected session.

#### Scenario: Select and search while a new-session draft exists
- **WHEN** the user moves rows or enters/exits search
- **THEN** no draft is erased, submitted or retargeted and search text never becomes a prompt.

#### Scenario: Empty composer and pointer selection
- **WHEN** the composer owns focus with an empty draft, or the user single-clicks a list row
- **THEN** editing does not open the selected session and single-click only selects a read-only preview; list Enter/double-click explicitly opens details.

#### Scenario: Handle a pending interaction
- **WHEN** a selected root/child requires permission, Question or Plan input and the user opens it
- **THEN** its real session interaction handles the exact request; overview selection does not answer or reject it.

### Requirement: Session management actions have explicit independent consequences

Return, Stop session work, Close session and Delete history SHALL remain distinct actions with named target and consequences. Close SHALL retain the existing runtime acknowledgement boundary. Permanent deletion SHALL require a separate target-bound confirmation and retain canonical/writer protections. Prefix timers or state changes SHALL NOT authorize a different action.

#### Scenario: Session settles between stopping and another key
- **WHEN** a busy target becomes idle before a repeated stop key
- **THEN** no close or delete is authorized.

#### Scenario: Confirm deletion while selection changes
- **WHEN** selection or binding changes after opening a deletion confirmation
- **THEN** confirmation cannot delete an unintended replacement or newly selected target.

### Requirement: Session cycling is stable and independent of overview filters

Previous/next session SHALL use stable open-session order, independent of Dashboard filter, grouping, live activity and transient preview. Overview SHALL use stable identity order by default, with state/directory grouping as explicit options; it SHALL distinguish execution activity from source/residency and distinguish keyboard focus, hover and current session. Narrow layouts SHALL preserve target, primary actions and input ownership.

#### Scenario: Current session is hidden by an overview filter
- **WHEN** the user cycles from a session absent from the filtered overview
- **THEN** another open session remains reachable in the stable open-session order.

#### Scenario: Activity changes while navigating
- **WHEN** runtime updates change activity or timestamps
- **THEN** the next/previous session order and focused target remain stable.

### Requirement: Shared TUI text layout preserves grapheme boundaries

Pager 与 Minimal 共用的内置文本换行、字符串宽度截断和搜索显示列映射 SHALL 使用与 Ratatui 相同的完整字素显示宽度。自动拆分长词及截断 SHALL 保留完整字素；原有分词、样式、软折行 joiner 与源文本关系 SHALL 保留。单个字素比可用列数更宽时 SHALL 保留为不可分的片段，由现有绘制边界裁剪。本要求覆盖字素完整位于文本 span 内的输入，不改变跨 span 的字素归属、textwrap 自定义 callback、终端的模糊宽度策略或字体。

#### Scenario: Mixed Chinese and composed symbols wrap
- **WHEN** 中文和英文中混有变体选择符 emoji、ZWJ emoji 或组合音标并在窄列宽换行
- **THEN** 可以容纳的输出行不超出可用显示列数，换行不拆开字素，按 joiner 重建可恢复源文本。

#### Scenario: Truncation preserves a complete symbol
- **WHEN** 共享字符串截断的宽度边界落在多码点字素内
- **THEN** 保留完整前缀字素并预留省略号宽度，结果不超过预算且不残留孤立的变体选择符或 ZWJ。

#### Scenario: Search follows a composed symbol
- **WHEN** 搜索匹配位于组合符号之后
- **THEN** 高亮的显示列与实际绘制列一致，搜索字节范围换行与正文使用相同断点。

证据入口：`crates/codegen/pager-render/src/render/wrapping.rs` 的 `wrap_ranges_trim`、`word_wrap_line_with_joiners`、`byte_offset_to_display_col`；`crates/codegen/pager-render/src/render/line_utils.rs` 的 `byte_offset_at_width`、`truncate_str` 及回归测试。

### Requirement: Completed child transcripts release reconstructible resident state

Pager SHALL release a finished, idle, unselected child's resident transcript, tool tracking and associated render resources when no replay/reload or viewer/interaction owner requires them. It SHALL retain canonical history, child identity, control generation, draft and interaction ownership, and live deduplication highwaters. Normal and Minimal SHALL share this lifecycle. Reopening SHALL reconstruct the transcript through the existing history projector. A failed history read SHALL remain visible and retryable without accepting a partial loaded state or preventing later history restoration.

#### Scenario: Sequential children finish
- **WHEN** many children finish sequentially without being selected
- **THEN** their transcript payloads and tool tracking are released while task metadata and durable history remain available.

#### Scenario: Selected completed child is left
- **WHEN** a selected child finishes and the user subsequently leaves its view
- **THEN** its visible transcript is retained until the selection is left, after which its reconstructible heavy state is released.

#### Scenario: Child is reopened repeatedly
- **WHEN** an unloaded child is opened, left and opened again
- **THEN** each open restores the task and execution history once, without losing current control identity, draft or terminal state.

#### Scenario: History read fails and recovers
- **WHEN** an unloaded child's history read fails and its original history later becomes readable
- **THEN** the failure is shown without marking history loaded, and another open restores the original history without duplicate partial content.

#### Scenario: Late presentation follows reclamation
- **WHEN** a late child notification arrives after reclamation
- **THEN** retained highwaters reject duplicates, and any accepted live presentation restores prior history before appending new content; a failed read does not block a later successful restoration.

#### Scenario: A presentation owner is still active
- **WHEN** a child is running, selected, reloading, or still has a viewer or transport interaction owning its presentation
- **THEN** reclamation does not discard that owner's state or response responsibility.

#### Scenario: Background task history is reconstructed
- **WHEN** a child with background task lifecycle rows is reclaimed and reopened
- **THEN** its original task prompt, start and terminal rows are restored once through the shared presentation reducers, entry links target the reconstructed rows, and existing stdout, cancellation and task state owners are preserved rather than replaced by history.

### Requirement: Canonical tool metadata versions its closed vocabulary

Canonical `grow/tool` metadata SHALL identify its closed kind and namespace vocabulary with one shared version. The current vocabulary SHALL use version 7 and include the native TODO read kind `plan_read`, distinct from the planning write kind. Subagent enumeration, status and wait SHALL retain their respective kinds in that same version 7 envelope. The checked-in schema and published interface notes SHALL describe the emitted vocabulary. Metadata SHALL remain descriptive and SHALL NOT grant tool authority.

#### Scenario: A subagent observation tool is presented
- **WHEN** canonical metadata is constructed for list_subagent, get_subagent_status or wait_subagent
- **THEN** it emits version 7 and the corresponding subagent_list, subagent_status or subagent_wait kind through the existing shared envelope.

#### Scenario: A native TODO read is presented
- **WHEN** canonical metadata is constructed for todo_read, including a renamed client-facing tool
- **THEN** it emits version 7 with kind plan_read and the actual registered name; the read completes its tool row without emitting an ACP Plan update.

#### Scenario: A closed vocabulary changes
- **WHEN** a new kind is added to the public metadata vocabulary
- **THEN** the emitted shared version and checked-in schema advance together; a stale schema fails the existing regression instead of silently accepting drift.

### Requirement: Session setup and Agent catalogs do not require Git configuration

Session creation/loading, Agent catalog discovery and configuration inspection SHALL NOT open Git configuration solely to locate the checkout or Git directory. An unavailable Git config SHALL NOT prevent those discovery steps. Operations that actually consume Git contents SHALL retain their own errors rather than declaring the repository healthy from a path-only result.

#### Scenario: Checkout config is a cloud placeholder
- **WHEN** session setup or Agent catalog discovery runs in a valid checkout whose Git config cannot be read
- **THEN** root-only discovery completes without triggering config reads, allowing session setup and catalog publication to continue.

#### Scenario: Actual Git content is unavailable
- **WHEN** a Git content operation needs configuration or other unavailable repository data
- **THEN** the existing Git operation reports its failure; path discovery does not synthesize content or suppress that failure.

### Requirement: Hunk action projections commit only after the action succeeds

Hunk action statistics, turn membership removal and affected identifiers SHALL reflect only successfully applied actions. A failing single action or file batch SHALL retain that file's pending hunks and action projections. Multi-file batches SHALL retain already committed successful files and SHALL NOT project a failing file as successful or simulate an all-project rollback.

#### Scenario: Single reject write fails
- **WHEN** the public hunk action encounters a write or delete failure
- **THEN** it returns the error with the hunk, its turn membership and action statistics still pending, without a successful removal projection.

#### Scenario: A file batch fails
- **WHEN** a file-scoped, turn-scoped or all-files batch cannot apply one file
- **THEN** that file's hunks are not counted or removed from their turn, while earlier successfully committed files remain represented by their actual result.

#### Scenario: Normal accept or reject succeeds
- **WHEN** a single hunk or file batch is successfully accepted or rejected
- **THEN** its content, statistics, turn membership and affected identifiers agree and the action is counted once.

### Requirement: Hunk rejection detects an already changed disk target

Before reverting a displayed hunk or file batch, the hunk owner SHALL compare the actual target's complete content and existence against the current-content snapshot used for that action. A differing target SHALL produce an explicit stale-content failure without overwriting or deleting the external content or projecting the action as successful. All reject scopes SHALL share this boundary. This contract SHALL NOT be described as providing atomic compare-and-swap isolation against arbitrary non-cooperating writes after that comparison.

#### Scenario: External edit precedes a reject
- **WHEN** a file changes on disk after its displayed hunks are cached but before a reject reads the target
- **THEN** reject reports a stale conflict, preserves the changed file and leaves its pending hunk, turn membership and statistics uncommitted.

#### Scenario: Creation or deletion is stale
- **WHEN** reject would delete a newly tracked file that has since changed, or restore a deleted file that now exists
- **THEN** it rejects the stale action and preserves the external state.

#### Scenario: File, turn or all reject includes a conflict
- **WHEN** a batch encounters a file whose disk state differs from its displayed snapshot
- **THEN** that file fails without mutation or success projection, while any earlier successfully applied files remain represented by their actual result.

#### Scenario: Target still matches
- **WHEN** the actual content and existence match the displayed snapshot
- **THEN** rejection applies the selected reversal through the existing successful action path and counts it once.

### Requirement: Incremental code navigation retains final removals

When the codebase index processes an ordered file-event batch, a path whose final effective event is removal SHALL be absent from the resulting definitions, references and file metadata. Earlier creation or modification in that batch SHALL NOT erase the removal. Rename source and destination paths SHALL retain their respective final effects. A later creation or modification after removal SHALL preserve the existing reindexing behavior. Unknown-path removal SHALL be harmless, unrelated paths SHALL remain available, and an already published index snapshot SHALL remain unchanged.

#### Scenario: Indexed file is modified then removed
- **WHEN** an indexed file is deleted and one accepted batch contains its modification followed by removal
- **THEN** the next index snapshot contains no definitions, references or metadata for that file.

#### Scenario: Creation does not prove an empty initial index
- **WHEN** a path ends a batch with removal after creation, including create-modify-remove or remove-create-remove sequences for a previously indexed path
- **THEN** its previous and intermediate index entries are removed rather than retained because the events were cancelled.

#### Scenario: Renamed destination is deleted
- **WHEN** a batch renames a file onto a previously indexed destination and then removes the destination
- **THEN** the resulting snapshot has no definitions, references or metadata for either path, while unrelated paths remain indexed.

#### Scenario: Recreated file and immutable earlier snapshot
- **WHEN** a removed path is later recreated with new content before the batch ends
- **THEN** the resulting snapshot reflects the new indexed content, and an earlier published snapshot retains its original content.

#### Scenario: Newly created file is removed before indexing
- **WHEN** a batch creates and removes a previously unknown path
- **THEN** processing succeeds with that path absent and does not remove unrelated entries.

### Requirement: LSP diagnostic attribution observes admitted document revisions

LSP document state SHALL publish the revision and UTF-16 end position of a didOpen or didChange notification atomically with successful local transport admission. A diagnostic handler observing the update's response SHALL see that admitted revision; it SHALL NOT permanently attribute the response to an older or unopened document because admission succeeded before revision publication. Failed notification admission SHALL preserve the previous document state. The synchronous admission boundary SHALL NOT wait for network responses or hold its state lock across asynchronous work.

#### Scenario: Fast push follows an admitted open

- **WHEN** didOpen admission succeeds and a versioned or versionless pushed report arrives before the sending caller resumes
- **THEN** diagnostic attribution waits for the admitted document state and can settle the first edit instead of recording an unopened-document verdict.

#### Scenario: Fast push follows an admitted change

- **WHEN** didChange admission succeeds for a newer revision and its pushed report races the local update publication
- **THEN** the report is attributed against the newly admitted revision and remains available to the pending diagnostic reader.

#### Scenario: Notification admission fails

- **WHEN** the transport rejects didOpen or didChange admission
- **THEN** the client does not advance tracked version, language or end position, and the next incremental replacement is computed from the last successfully admitted text.

#### Scenario: A stale or unsolicited report arrives

- **WHEN** a report describes an older revision, a document never admitted, or a revision beyond what was admitted
- **THEN** existing revision and unopened-document boundaries remain in effect; the admission fix does not make those reports settle an unrelated edit.

### Requirement: ClientFS 文件操作的摘要与 size 来自同一次当前读取

`workspace.client_fs_stat` 与 `workspace.client_fs_read_file` 对文件的响应 SHALL 在对当前打开文件的同一次流式读取中产生全内容 SHA-256、请求 range 字节与上报 size；SHALL NOT 以 `(size, mtime_ms)` 等元数据元组缓存或复用摘要，SHALL NOT 将预读取的 metadata `len()` 作为文件响应的 size。元数据 SHALL 仅决定节点类型与 mtime 显示。普通并发原地 writer 下本操作不提供文件系统原子快照，该一致性 SHALL NOT 被宣称为瞬时全文件快照。既有 root-confinement、symlink 逃逸排除、read cap 与 binary-safe 编码行为保持。

#### Scenario: 同 size 且保持 mtime 的原地改写

- **WHEN** 文件已被 stat/read 后以相同长度的新内容原地改写，且 mtime 恢复为原值（同毫秒）
- **THEN** stat 与 read_file 返回的 hash 等于新内容全量 SHA-256，read_file 的 range 内容为新字节，size 等于新内容长度，mtime_ms 显示不变。

#### Scenario: 同 size、同毫秒不同纳秒的改写

- **WHEN** 文件以相同长度新内容改写，且 mtime 恢复到同一毫秒内的不同纳秒值
- **THEN** stat 与 read_file 返回的 hash、range 字节与 size 反映新内容，mtime_ms 显示不变。

#### Scenario: atomic replacement 保持元数据

- **WHEN** 以同长度临时文件 rename 原子替换目标文件，并将 mtime 恢复为原值
- **THEN** stat 与 read_file 返回的 hash 等于替换后内容的全量 SHA-256，size 等于替换后长度。

#### Scenario: 既有边界行为保持

- **WHEN** 越权路径、symlink 逃逸、超出 read 预算的请求或非 UTF-8 内容到达 client_fs 操作
- **THEN** root-confinement 拒绝、symlink 逃逸拒绝、read cap 截断与 binary-safe 编码降级行为与既有契约一致。

### Requirement: Stdio bridge observes closed sessions before reconnect replay

The CLI stdio bridge SHALL deliver each nonempty outgoing message to its existing replay-cache parser before forwarding. The parser SHALL apply its supported session close operations to the same replay owner as initialize/new/load and SHALL leave unrelated methods unchanged. Closed sessions SHALL be excluded from later reconnect loads and primary restored-session selection; other cached sessions SHALL retain their deterministic replay order.

#### Scenario: Closed session is excluded through the real forwarding path

- **WHEN** the client forwards initialize, loads two sessions, closes one with a supported close method and reconnects to a replacement leader
- **THEN** the replacement receives no load for the closed session, receives one load for the remaining session and reports an open primary restored session.

#### Scenario: Unrelated content contains lifecycle text

- **WHEN** an unrelated outgoing method includes lifecycle method text in its payload
- **THEN** the message is forwarded without mutating the replay cache according to payload text.

### Requirement: Crash evidence survives failed report publication

Crash recovery SHALL return an observable error for existing-file read or report/history publication failure. It SHALL retain valid raw evidence until both its primary report and history report have been published with supported file and directory durability barriers. Published reports SHALL be private on Unix from creation, and failure SHALL NOT return a nonexistent report path as success. A partially published report SHALL NOT cause raw evidence to be consumed before the remaining publication succeeds. Missing or empty raw files SHALL remain a normal no-crash observation; nonempty malformed evidence SHALL remain available with an explicit parse error.

#### Scenario: Primary report cannot be published

- **WHEN** a valid raw crash exists but primary report publication fails
- **THEN** recovery returns an error, the original raw bytes remain available, and no report success is claimed.

#### Scenario: History publication fails after primary success

- **WHEN** primary publication succeeds but history creation, write or supported synchronization fails
- **THEN** recovery reports failure and retains the same raw crash for retry; the published primary report remains available.

#### Scenario: Storage recovers

- **WHEN** the same preserved crash is retried after publication storage recovers
- **THEN** recovery reports its original identity only after primary and history are committed, and raw consumption follows that commit.

#### Scenario: Older crash is recovered after newer history

- **WHEN** existing history is at its retention bound and a recovered crash has an older timestamp than the retained records
- **THEN** that call's pruning preserves the just-published crash archive, prunes other oldest eligible records within the existing bound, and only then permits raw consumption.

#### Scenario: Startup recovery is blocked

- **WHEN** CLI startup receives a crash recovery error
- **THEN** it reports the blocked recovery and retains terminal restoration without installing capture that truncates the preserved raw file.

### Requirement: Stdio creation replay state follows the JSON-RPC request identity

The CLI bridge SHALL associate each pending session/new snapshot with that request's exact JSON-RPC ID and SHALL settle it only upon a matching response. Numeric and string IDs SHALL remain distinct. A matching error or unusable success SHALL discard only that pending creation. A matching successful creation SHALL cache its assigned session ID with that request's cwd and MCP declaration; unrelated responses SHALL NOT consume another creation. Duplicate settled responses and unconfirmed creations SHALL NOT add reconnect loads. Existing deterministic confirmed-session replay and close removal SHALL remain intact.

#### Scenario: Overlapping creations respond in reverse order

- **WHEN** two session/new requests with different IDs and cwd/MCP snapshots receive successful responses in reverse order
- **THEN** both confirmed sessions retain their own request snapshots and each is loaded exactly once on reconnect.

#### Scenario: Error and unrelated response interleave

- **WHEN** one pending creation errors while a load response and another creation response arrive
- **THEN** only each matching creation is settled, the load response does not take either snapshot, and only successfully confirmed open sessions are replayed.

#### Scenario: Numeric and string IDs differ

- **WHEN** creations use numeric 1 and string "1"
- **THEN** their responses settle separate entries and cannot exchange cwd or MCP snapshots.

### Requirement: Advisory question responses use current user input admission

Pager SHALL present advisory questions without marking the session as waiting for the user or blocking its composer. A later user response SHALL be admitted as new user input through the ordinary durable input path, with the original question and recommendation attributed as context. It SHALL NOT complete an old tool again or revive a stopped Goal.

#### Scenario: Answer after the original task ended

- **WHEN** the user responds to an advisory question after its original tool and task have ended
- **THEN** the response is submitted to the current owning session as new user input, and the historical tool keeps its single original result.

#### Scenario: User explicitly opens the reply editor

- **WHEN** the user opens an available advisory reply from its history card
- **THEN** the source view's local question editor receives keyboard input immediately, preserves the ordinary composer for restoration, and does not mark the session as awaiting a blocking answer.

#### Scenario: Reply is drawn after an earlier card changes estimated height

- **WHEN** a new reply prompt is pinned at the viewport top and rebuilding the layout changes an earlier advisory card from its measured height to an estimate before the reply body arrives
- **THEN** the preserved position follows the same prompt in the current layout, and the body that fits below it is drawn without additional navigation; a stale absolute offset does not enable a sticky header that hides the body.

#### Scenario: Response admission fails or is retried

- **WHEN** the response fails durable admission or the client retries the same submission
- **THEN** failed text remains available and the stable input identity prevents duplicate accepted input.

#### Scenario: Leader forwards a provisional presentation

- **WHEN** an advisory question with effective blocking=false is presented through the leader
- **THEN** its bounded presentation request uses the current driver path and is not retained or replayed as a pending shared human interaction; other attached clients recover the suggestion through ordinary tool history, while blocking question sharing remains unchanged.

### Requirement: Blocking question preference is persistent

Settings SHALL expose whether the Agent may select nonblocking questions. This preference SHALL default to enabled, persist through the existing raw settings transaction, and govern new question admission after a successful live settings update and after restart. Questions already admitted SHALL retain their effective mode.

#### Scenario: Disable and reload

- **WHEN** the user disables nonblocking questions and later reconnects or restarts
- **THEN** newly admitted Agent questions remain blocking until the user changes the preference again.

### Requirement: Parent sampling tools show dispatch completion in place

Pager SHALL display a parent `set_subagent_model` call using one compact tool row whose state changes in place from dispatching to queued or failure. The row SHALL retain the target and requested model and/or effort. A queued result SHALL mean target actor admission only and SHALL NOT claim that the new selection is already applied. Detailed and raw views SHALL retain the full arguments and result.

#### Scenario: A busy child admits a selection

- **WHEN** a parent sends a model or effort selection and the busy child admits it before its current Step closes
- **THEN** the same tool row changes from dispatching to queued without a second completion row or an applied claim.

#### Scenario: Dispatch is rejected

- **WHEN** the target or selection is rejected
- **THEN** the original tool row shows failure and preserves the error rather than remaining in dispatching or showing queued.

#### Scenario: Completion is observed again

- **WHEN** the same tool completion is repeated or restored within its owning session
- **THEN** Pager retains one completed row for that call and preserves its target and requested fields.

### Requirement: Child sampling tools retain ordinary control feedback

A host-authorized parent tool selecting child sampling SHALL enter the child's existing Sampling control feedback and durable receipt path using a host-owned operation identity. Child UI SHALL show the admitted pending control and the ordinary terminal control notice when the effective selection changes. The control SHALL remain distinct from user input, and a queued parent tool result SHALL NOT establish application. Existing closed-Step application, no-op, supersession, failure and hydration behavior SHALL remain authoritative.

#### Scenario: Selection applies after a Step

- **WHEN** a child receives an authorized parent selection while a Step is running
- **THEN** the child shows pending control while its current selection remains unchanged, and after that Step closes it records the ordinary applied receipt and displays one Sampling control notice.

#### Scenario: Initial child controls precede opening the child view

- **WHEN** the parent receives queued before the user opens its running child and child startup crosses asynchronous parent lifecycle publication
- **THEN** the child initial control authority is published after its Spawned route is established and before its first prompt or live Pending, so opening the child retains the ordinary pending display without accepting an unknown actor epoch.

#### Scenario: Effort is selected alone

- **WHEN** the parent changes only reasoning effort
- **THEN** the child composes it with its latest desired model, displays the effective applied selection and does not restore a stale model.

#### Scenario: No change or superseded control

- **WHEN** the selection is a no-op or a newer admitted control supersedes it
- **THEN** existing terminal receipt and no-op/supersession presentation semantics are retained without claiming a switch that did not occur.

#### Scenario: Application cannot be durably confirmed

- **WHEN** the selection's terminal control event fails persistence
- **THEN** the existing finish path reports the failure and does not synthesize a durable applied notice, even if the parent earlier received queued.

#### Scenario: Hydration and recovery

- **WHEN** a session merely restores or reloads its persisted model selection
- **THEN** it does not manufacture a parent tool control, a user prompt or a new switch notice.

### Requirement: PTY session controls acknowledge the owned child lifecycle

PTY Session SHALL retain one owner for its directly spawned child, stop and timeout requests, actual exit status, and final output delivery. Reader EOF SHALL NOT establish child retirement. Stop success SHALL require confirmed child settlement and owned I/O completion; cancellation of an observer SHALL NOT cancel an admitted stop responsibility. Natural exit SHALL close the service unless linger is enabled. Explicit stop and the configured startup timeout SHALL close the session regardless of linger. Failed settlement SHALL remain observable rather than returning success.

#### Scenario: Child exits with final output
- **WHEN** the child writes its final line and exits with a nonzero status
- **THEN** complete terminal observation contains that output and the actual status, and EOF alone cannot supply a fabricated successful exit.

#### Scenario: Explicit stop or timeout
- **WHEN** stop is requested or the original timeout expires, including a linger session
- **THEN** the original child owner settles that request once, exposes its real terminal result or an explicit failure, and does not extend the deadline on repeated observations.

#### Scenario: Natural linger
- **WHEN** a child naturally completes under linger
- **THEN** the service retains final screen and status until a later explicit stop or timeout requests service shutdown.

### Requirement: PTY services consume the Session terminal owner

The PTY HTTP/WS service and CLI SHALL consume the Session's control and completion handles without holding the outer Session lock across shutdown waits. HTTP stop SHALL report success only after confirmed settlement. WS terminal status SHALL agree with the Session's actual result and bounded connection cleanup SHALL not indefinitely block service shutdown. Bind, registration and serve failures after child spawn SHALL clean up that exact child owner. Name cleanup SHALL remove only the registration still pointing to the current server's port; force replacement SHALL NOT authorize stopping the previous registered PID.

#### Scenario: Service startup fails after spawn
- **WHEN** bind or name registration fails after this CLI has spawned its child
- **THEN** this child is settled and the startup failure remains visible, including an explicit cleanup failure if settlement cannot be confirmed.

#### Scenario: Stop with an open WebSocket
- **WHEN** HTTP stop is requested while a WS is observing the same session
- **THEN** successful stop and the WS closed result describe the same actual child exit, and a slow WS cannot hold service shutdown indefinitely.

#### Scenario: Name has been replaced
- **WHEN** this server ends after another server has force-replaced its name registration
- **THEN** cleanup leaves the replacement's registration and process intact.

### Requirement: Crash address symbolication requires matching image provenance

Crash recovery SHALL not resolve captured absolute instruction pointers using the recovering process's current address map unless matching captured image and load provenance has been established. For capture formats without that provenance, reports SHALL preserve every raw instruction pointer and explicitly identify automatic symbolication as unavailable, without inventing function names or file locations. PID or version equality alone SHALL not establish matching address-space provenance. Existing report and raw evidence durability SHALL remain in effect.

#### Scenario: Old IP overlaps a current function
- **WHEN** an unverified captured address happens to point into a known function of the recovering process
- **THEN** recovery retains the original raw address but does not attribute the crash to that current function.

#### Scenario: A PIE process restarts with another slide
- **WHEN** capture and recovery execute with different address-space slides and the capture lacks module/load metadata
- **THEN** the report preserves captured addresses and explains the missing provenance rather than attempting current-map symbolication.

### Requirement: Skills management responses belong to their requesting session binding

Pager skill-list and toggle operations SHALL send the exact sessionId and preserve the originating session binding epoch through asynchronous completion. Before changing catalog data, errors or pending-action state, Pager SHALL confirm both the current session and its binding epoch. Toggle SHALL retain the existing global disabled configuration and baseline refresh semantics.

#### Scenario: Session view is rebound before completion

- **WHEN** a list or toggle response arrives after its view changes from session A to B, or from A to B and back to A
- **THEN** the stale response does not change the current view's skill data, error or pending-action state.

#### Scenario: Same binding receives its catalog

- **WHEN** a skill-list or toggle operation completes under the same sessionId and binding epoch that initiated it
- **THEN** Pager applies the returned management catalog normally and retains the existing refresh behavior.

### Requirement: Crash captures retain per-process file ownership

When crash capture is enabled, each installation SHALL exclusively create its own private raw file and retain an OS-backed claim on the exact capture handle until its final write or process retirement. Another process's startup SHALL NOT truncate, read, consume or remove a claimed raw file. Recovery SHALL obtain an exclusive nonblocking claim before reading or consuming evidence, serialize report publication and retention, and distinguish crashes captured in the same second. Raw evidence SHALL remain intact until the existing report and history durability boundaries succeed. Existing raw evidence from the former single-file layout SHALL remain recoverable.

#### Scenario: Another process starts while capture is live
- **WHEN** A holds a live capture and B starts capture or recovery in the same directory
- **THEN** B uses a distinct capture file and leaves A's bytes and file identity untouched.

#### Scenario: A captured process dies
- **WHEN** A's capture owner retires and C successfully claims its nonempty raw file
- **THEN** C publishes that crash's report and unique history before consuming only the claimed raw file.

#### Scenario: Concurrent recovery and same-second crashes
- **WHEN** multiple recoverers observe two completed captures with the same timestamp
- **THEN** only a claim holder consumes each capture, publication/retention is serialized, and the two crash histories cannot overwrite one another by timestamp alone.

#### Scenario: Empty or failed capture recovery
- **WHEN** recovery sees a claimed empty capture or encounters read, parse or publication failure
- **THEN** a live capture remains untouched; only a successfully claimed inactive empty file may be removed, and nonempty failed evidence remains available with an observable error.

### Requirement: Resident exit tree evidence reuses the canonical validated owner

Resident session-tree suspension SHALL query the existing canonical owner for a coherent runtime lifecycle and complete Spawned/Ended projection, without copying unrelated history bodies or replaying the entire already-validated Timeline solely to reconstruct child facts. The projection SHALL retain original event identity, sequence and child/result references. Cold or otherwise unvalidated storage sources SHALL retain their complete existing validation. Suspension SHALL reobserve child facts after the existing retirement frontier and SHALL preserve durable checkpoints and physical writer retirement requirements.

#### Scenario: Long unrelated history
- **WHEN** a resident session with long ordinary history requests confirmed exit
- **THEN** tree coordination obtains the same canonical child facts through the narrow owner projection without copying unrelated history bodies or reconstructing their Surface.

#### Scenario: Child finishes during suspension
- **WHEN** a child terminal is committed while suspension drains its owners
- **THEN** the post-retirement projection observes that original terminal and the final tree remains consistent with verified child identity and result references.

#### Scenario: Source is cold or unavailable
- **WHEN** a tree source must be loaded from storage or its canonical query fails
- **THEN** cold source validation remains required and query failure remains an unconfirmed error rather than an empty successful tree.

### Requirement: Live image maintenance uses committed owner evidence

Startup image-asset maintenance for a resident session SHALL obtain retained image references from the existing validated canonical owner, including committed historical User references no longer present in the Surface, without rereading and replaying the whole live Timeline. The existing artifact gate, contained-directory deletion and writer retirement ownership SHALL remain in force. Failed authority queries SHALL preserve all assets, and cancellation SHALL stop optional cleanup without detaching an accepted deletion or claiming an unfinished worker has retired.

#### Scenario: Immediate exit after loading long history
- **WHEN** a long-history session begins startup image maintenance and immediately requests exit
- **THEN** image maintenance does not add another full-history disk decode and replay to the service retirement barrier, and exit still waits for all required confirmations.

#### Scenario: Historical and orphan image batches
- **WHEN** image assets include a committed historical batch removed from the current Surface and an unreferenced recognized batch
- **THEN** maintenance preserves the committed batch and may remove only the unreferenced recognized batch under the existing gate and contained directory authority.

#### Scenario: Maintenance is cancelled or authority fails
- **WHEN** cleanup is cancelled or the committed-reference query is unavailable
- **THEN** no unconfirmed reference is treated as absent, pending cleanup stops conservatively, and the exact worker ownership barrier still completes before successful exit.

### Requirement: Suspended tree execution waits for load finalization

A cold executable resume SHALL prepare and reconcile the suspended tree while execution admission is closed. Shell SHALL complete load reconciliation and commit the resume usage boundary before releasing the original tree for execution. The load response SHALL retain any preserved foreground identity. Pager SHALL enable ordinary input at its existing successful load boundary.

#### Scenario: An active Goal is restored from a suspended session

- **WHEN** the latest history page can be shown while load reconciliation or resume accounting is still pending
- **THEN** the suspended tree stays gated and cannot start a new Goal turn or continue a preserved turn. Successful finalization releases the same owners through the existing tree release path.

#### Scenario: A suspended turn is preserved by the checkpoint

- **WHEN** a successful cold load restores a checkpointed foreground turn
- **THEN** the load response identifies the preserved foreground and execution continues under that owner after the load's recovery and accounting work.

### Requirement: Session history loads from the newest page on demand

Interactive executable resume SHALL make the runtime available as soon as required execution state is verified. Presentation independently reads a bounded recent page of canonical history, and older pages are loaded on demand. Page reads SHALL bind session, selected branch and fixed history cut. Pages SHALL preserve ordered projection, response boundaries and exact stable identities, with positions independent of live delivery.

#### Scenario: Long closed history
- **WHEN** a session opens for interactive resume after shutdown or process loss with an executable publication covering the selected branch
- **THEN** the runtime can become ready independently of the presentation worker. The most recent page is readable without scanning the closed prefix, and older pages are read on demand.

#### Scenario: Older page and live update overlap in time
- **WHEN** an older page completes after runtime readiness while new updates arrive
- **THEN** historical rows appear once at their original order, viewport and selection anchors remain stable, and the older page does not change current controls or live delivery position.

#### Scenario: Newest page is delayed or fails after execution readiness
- **WHEN** the local cold runtime has reconciled and acknowledges load before the newest page completes
- **THEN** Pager accepts ordinary input and live updates. The page is bound to the loaded session and branch, and if it arrives it is inserted ahead of those live rows without applying historical controls. A page read failure leaves execution ready and preserves the cursor for a retry.

#### Scenario: Older page is unavailable or stale
- **WHEN** a requested page cannot be verified or belongs to a retired session/branch generation
- **THEN** it is not merged into the active view, and a ready runtime remains usable.

#### Scenario: A large response or tool group spans pages
- **WHEN** one response or tool group would exceed the bounded page byte budget
- **THEN** pages preserve source order and the group's stable identity across continuation boundaries without loading the whole group as a prerequisite for the first page.

#### Scenario: History scale is measured at an equal published frontier gap
- **WHEN** release binaries run the terminal acceptance with three pairs per size and closed history above 515 MB
- **THEN** the captured working Surface and unpublished suffix are equivalent. The harness separately measures first synchronized frame, first visible history, execution readiness, actual input echo, first accepted operation and exit. A fresh fixture also measures direct Ctrl+D from the idle prompt with no preceding operation. Executable first launch is measured independently of session first open.

#### Scenario: A paged Tool terminal depends on an in-progress update
- **WHEN** an indexed Tool update changes presentation fields while reporting an in-progress status, and a later terminal update omits those fields
- **THEN** the terminal presentation preserves the latest committed values, including when the in-progress update is on an older page.

#### Scenario: Closed Turn completion presentation grows
- **WHEN** a published session contains many historical Turn completion updates
- **THEN** the recent and older page readers load their original rows by position. These historical updates do not enter the resident history projection or finish a live Turn.

#### Scenario: A fork inherits assistant or reasoning history
- **WHEN** a copied session publishes display references to its own seed messages and those messages later leave the working Surface
- **THEN** cold execution does not reopen those archived display references. Each requested page resolves the original child-local message and preserves the original display position and metadata. An oversized inherited message uses the same bounded byte continuation as an admitted response and never acquires a provider admission identity.

### Requirement: Transformed branches page selected canonical history

Interactive history pages after a published rewind or image projection SHALL seek the selected branch at a captured cut. They SHALL preserve original display order, exact identities, and response and Tool continuation coordinates with bounded request work.

#### Scenario: Earlier preview and later canonical admission cross the selected cut
- **WHEN** a rewind preserves or discards a response with a distinct physical candidate anchor
- **THEN** recent and older pages apply the same response ownership and display selection as full history, keeping the original anchor for surviving rows.

#### Scenario: An older page arrives after another branch selection
- **WHEN** the response belongs to a retired branch cut
- **THEN** it does not update the new view, execution readiness or live notification cursor.

#### Scenario: An image projection has replaced a model-visible image
- **WHEN** the user requests an older page of that session
- **THEN** the page applies the existing historical display policy without using display evidence to restore a removed image to the current model Surface.

### Requirement: Main transcript scrolls through bounded history windows

普通主 view SHALL 将按需历史页显示在同一有序 transcript 中；键盘滚动、滚轮、滚动条及 turn 导航接近未加载边界时 SHALL 触发相应有界页读取。窗口 SHALL 支持向旧和向新续读，保留稳定实体、选择和 viewport 逻辑位置。正文、工具及完成结果跨页 SHALL 合并为与同截点完整投影一致的内容，重复或重叠读取 SHALL NOT 复制内容。历史页 SHALL NOT 修改当前控制、live cursor 或用量账本。

#### Scenario: Three pages load through ordinary scrolling
- **WHEN** 用户 resume 至最近页并通过滚轮、PageUp 或滚动条访问更早历史
- **THEN** 相应内容加载进主 view，可连续上下浏览；后续页不替换成独立页面，也不丢失上一段浏览能力。

#### Scenario: Prepending while live updates arrive
- **WHEN** 用户停在多行消息中间且选中内容，旧页返回的同时到达实时事件
- **THEN** 原实体、选中内容和 viewport 逻辑行保持，历史及实时内容各出现一次。

#### Scenario: A response and Tool span page boundaries
- **WHEN** 长响应、Tool start/progress/terminal 以不同读取顺序或重叠重试跨页到达
- **THEN** 最终字节和可见顺序与同 cut 的完整投影一致，一个 Tool 保持唯一实体，旧 progress 不覆盖 terminal。

#### Scenario: A page fails or its owner is replaced
- **WHEN** 读页失败，或期间切换会话、重绑、切换分支或发起新的历史跳转
- **THEN** 失败保留可重试边界和既有内容；失效结果不覆盖新窗口、控制、选择或执行 readiness。

#### Scenario: Minimal initial recent page
- **WHEN** Minimal 恢复会话并首次成功采用最近页，期间可能已有 live 回声完成 native 提交
- **THEN** 最近页尚未打印的实体通过正常 native commit 输出一次，已打印的回声保留原提交事实；后续补页和重读不将已打印内容重新置为待输出。

#### Scenario: Minimal already printed recent rows
- **WHEN** Minimal 的最近内容已经提交到 native terminal，用户随后浏览更早历史
- **THEN** 历史通过可重绘的有序虚拟窗口呈现，已打印顺序不被伪造修改；返回 live 不重复提交旧页或已打印实时内容。

证据入口：`crates/codegen/pager/src/app/agent_view/input.rs`、`app/root/dispatch/task_result.rs`、`scrollback/state/`、Minimal 渲染 seam；`crates/codegen/shell/src/agent/mvp_agent/history_paging.rs`。

### Requirement: Timeline locates unloaded canonical history

开启右侧时间线时，客户端 SHALL 额外按需读取与正文同 session/branch/cut 的轻目录，包含每个可见用户消息发生的稳定位置与有限预览。目录范围 SHALL NOT 受正文已加载范围限制，重复文本 SHALL 保留不同发生身份。点击未加载目标 SHALL 直接读取包含该目标的有界邻近窗口并在主 transcript 显示，不以遍历所有中间正文页作为前提。

#### Scenario: Navigate to an old unloaded prompt
- **WHEN** 主 view 只加载最近页，用户点击右侧时间线较早位置
- **THEN** 客户端按该位置加载必要目录与目标附近正文，精确对准所选 prompt；之后可向两端续读或返回 live tail。

#### Scenario: Identical text occurs twice
- **WHEN** 两条不同历史用户消息文本相同
- **THEN** 时间线保留两个可区分目标，点击分别定位各自原始发生位置。

#### Scenario: A jump is superseded or unread history lies between windows
- **WHEN** 目标读取期间用户选择另一个目标，或远跳窗口与 live tail 不相邻
- **THEN** 旧结果不抢占新目标，未加载区间保持明确，不将不相邻历史拼成连续内容。

证据入口：`crates/codegen/pager/src/views/timeline.rs`、`app/agent_view/{render,mouse}.rs`、`scrollback/state/timeline.rs`；Shell history/projector 及 user echo/boundary 索引。

### Requirement: Token surfaces preserve accounting scope and completeness

客户端 SHALL 区分当前上下文占用、lifetime 消费和逻辑 Turn 结果用量。上下文占用 SHALL 来自当前请求投影，lifetime 与 Turn 结果 SHALL 来自可恢复的已结算账本；正文分页、折叠、窗口卸载与时间线跳转 SHALL NOT 重算或累加消费。各结果格式 SHALL 保留总消费完整性、缓存分类可用性与未知费用，不得将未知费用显示为精确零。

#### Scenario: History loading changes display but not spending
- **WHEN** 用户反复加载旧页、远跳、折叠或卸载窗口
- **THEN** lifetime token、模型分项及已有完成结果不变；新真实结算仍准确且只计一次。

#### Scenario: Context shrinks while lifetime grows
- **WHEN** compaction 缩小当前请求上下文，而主模型或 Sideband 产生新消费
- **THEN** 上下文占用可下降，lifetime 按实际结算增加，二者名称与来源明确，不互相覆盖。

#### Scenario: Child consumption is not finally settled
- **WHEN** 会话有尚未最终结算的模型调用或子 Agent
- **THEN** 当前累计以已记录消费呈现，并保留仍有待结算工作的可见语义；阶段性 child 快照不与最终累计 bill 重复相加，不把瞬时未结算伪造成精确零或永久未知事实。

#### Scenario: A result is incomplete in streaming messages output
- **WHEN** 本轮消费或费用不完整，最终结果经 streaming-messages-json 输出
- **THEN** 输出保留不完整语义，未知费用为 null 或缺失，不能只在内部日志告警后输出外观精确的零费用。

证据入口：`crates/codegen/pager/src/acp/meta.rs`、`headless/reducer/messages/{usage,wire}.rs`、TUI session usage reducer；`crates/codegen/shell/src/session/actor/updates.rs`。

### Requirement: Scrollback gap anchors follow their preceding entry

Scrollback SHALL 在viewport顶端位于entry后的布局间隙时保留该间隙相对前一entry末尾的位置。历史前插或换宽重排SHALL NOT 将它夹到正文内容行；正文逻辑行内的锚点仍按新行高夹紧。

#### Scenario: A gap anchor roundtrips without a layout change
- **WHEN** viewport顶端落在一行entry后的gap，随后capture并在同几何restore
- **THEN** 顶端仍为相同gap行，不跳到前一内容行。

#### Scenario: A preceding entry changes geometry
- **WHEN** 补入旧历史或换宽使该entry的位置或高度变化
- **THEN** viewport锚到原entry之后的相同gap偏移，正文内锚点继续保持原逻辑行语义。

### Requirement: Paged history restores task state independently of transcript pages

分页load SHALL 从同一选定Timeline cut恢复后台命令的Tasks状态，任务行 SHALL 不依赖开始或终态所在正文页是否已加载。此恢复 SHALL 不执行命令、重放正文、推进正文cursor或native commit，亦不覆盖已保留的更新live任务事实。

#### Scenario: Task start is outside the latest page
- **WHEN** 挂起结算命令的开始记录在旧正文页，终态在所选cut内，客户端只加载最近页
- **THEN** Tasks历史恢复同task/tool-call身份的终态和真实记录耗时，正文仍按有界页展示。

#### Scenario: Task state replay is repeated or followed by an Around page
- **WHEN** 同cut任务状态重复到达，或时间线跳转替换已加载正文区间
- **THEN** Tasks不增加重复行、不退回Running、不丢保留输出或取消状态；正文页独立安装且native提交事实不变。

#### Scenario: A stale unfinished task is reconciled after paged load
- **WHEN** 同cut任务状态中保留未结算start，随后既有冷恢复reconciliation送达终态
- **THEN** 中心任务行正确终结，state-only恢复不先追加一份正文或完成通知。

### Requirement: Selected direct subagents retain their terminal state during paged resume

Pager SHALL use the matching canonical terminal at the selected history cut to settle any unfinished task row for a direct child selected by descendant restoration. The task state SHALL be independent of whether the transcript page containing its terminal has arrived. A synthesized lifecycle update for this purpose SHALL NOT add a transcript block, advance the history cursor, or dispatch child work. An already displayed terminal for the same child SHALL be preserved.

#### Scenario: A selected child ended outside the loaded transcript page
- **WHEN** paged resume selects a direct child and its matching canonical terminal, while no terminal transcript row has been loaded
- **THEN** the task row retains the recorded outcome and elapsed time, the child is idle, and the task does not expose cancellation or make the root wait for a running child.

#### Scenario: Restore overlaps a terminal or an open child
- **WHEN** a selected child already has a terminal in the view, or a different selected child has only a canonical spawn
- **THEN** restoration keeps the existing terminal and leaves the open child active without creating additional transcript lifecycle rows.

### Requirement: History pages restore exact subagent navigation and terminal state

Each adopted history page SHALL supply the child ownership required by the subagent rows in that page from the same validated cut, including exact ancestors for nested children. A view SHALL bind these facts to the requesting session, load generation and cut. Page adoption SHALL preserve the canonical direct parent and lifecycle-root coordinates, terminal state, and availability of the corresponding child view. A confirmed pre-launch failure SHALL display its outcome independently of Result availability. Child history traversal SHALL verify its Seed and any required Result before use. The existing optional 1 MiB load metadata budget SHALL NOT suppress ownership selected by the page.

#### Scenario: An archived child appears in a page
- **WHEN** an adopted Latest, Before, After or Around page names a child whose spawn is outside the loaded transcript or working set
- **THEN** the exact child can be inspected, its terminal state comes from the same cut, and no additional lifecycle row is inserted.

#### Scenario: The optional load payload is too large
- **WHEN** the 1 MiB budget omits optional load ownership and the client adopts a page containing a child
- **THEN** the child and its required ancestors are still resolved against that page's cut.

#### Scenario: A nested child lacks terminal presentation
- **WHEN** a selected nested child has a matching Ended in the lifecycle root and a valid direct parent edge
- **THEN** the task keeps the canonical terminal, even without a Finished presentation row, and does not offer cancellation or obstruct the root as a running child.

#### Scenario: Startup fails before child storage exists
- **WHEN** the root records an exact terminal for a selected delegation without a child result or a child session
- **THEN** the task displays the recorded outcome and no live cancellation or child detail is offered for the unavailable session.

### Requirement: Resident loads restore the current Workflow task state

A resident session/load SHALL give the loading client the current tracked Workflow revisions after history replay and before successful load completion. A Workflow snapshot SHALL follow the existing revision ordering and clear semantics. Applying the snapshot SHALL update task state without adding a historical transcript row or starting work.

#### Scenario: A second client joins while a Workflow child runs
- **WHEN** client A observes a newer live Workflow revision with a running child and client B attaches to the same resident session
- **THEN** client B receives the current revision and running child at load completion, including changes newer than the last durable display row.

#### Scenario: An existing client has a newer revision
- **WHEN** the view already observed a newer update or a clear
- **THEN** an older load snapshot does not replace that state, and applying the snapshot does not alter the transcript.

### Requirement: Session load restores resident scheduler state

When `session/load` attaches to a resident session, it SHALL return the current scheduler snapshot from that session's scheduler owner. The snapshot SHALL include the scheduler generation and revision and every current task's next fire time and last admitted subagent identity. Pager SHALL reconcile its scheduled-task projection from this snapshot after replay and SHALL ignore scheduler notifications older than the adopted snapshot version.

#### Scenario: Load after a recurring task fired

- **WHEN** a resident recurring scheduled task fires and a second client then loads the same session
- **THEN** the load snapshot restores the advanced `next_fire_at` and fired child identity, even when historical replay contains only the earlier creation event

#### Scenario: Scheduler notification races load snapshot adoption

- **WHEN** a live scheduler notification arrives before or after the load response with a generation/revision older than the adopted snapshot
- **THEN** Pager keeps the snapshot's task state and does not roll back its next fire time or child link

#### Scenario: Newer notification races an older multi-task snapshot
- **WHEN** a notification advances or deletes task A after snapshot version N, before Pager adopts snapshot N, while the snapshot also contains an unchanged task B
- **THEN** Pager preserves task A's newer state (or deletion) and still refreshes task B from snapshot N
- **AND** replay-only tasks absent from snapshot N are removed unless a newer notification changed that task

#### Scenario: Different task notifications arrive out of revision order
- **WHEN** task A receives revision 12 and task B's revision 11 notification arrives afterward, with a complete snapshot floor at revision 10
- **THEN** Pager applies both updates by their per-task versions
- **AND** the revision 12 update for task A does not reject task B's revision 11 update

#### Scenario: A newer scheduler generation starts before its snapshot
- **WHEN** a live notification from a newer scheduler generation arrives before that generation's complete snapshot
- **THEN** Pager accepts events from that generation without applying the prior generation's revision floor
- **AND** Pager ignores late live events from older generations

#### Scenario: An absent one-shot fires after the complete snapshot
- **WHEN** a fire notification with no next fire time arrives for a task absent from the current snapshot
- **THEN** Pager does not create a scheduled-task row for it

#### Scenario: No resident scheduler is available

- **WHEN** session load has no resident scheduler handle
- **THEN** no scheduler snapshot is included and existing replay behavior remains available

### Requirement: Skill identity and terminal status survive width changes and history paging
Skill rows SHALL preserve the requested identity, resource and terminal outcome in live and fully reconstructed history. At narrow widths, the row SHALL reserve room for the outcome and show a distinguishing resource suffix when space permits. Detailed failures SHALL expose the returned reason.

#### Scenario: Long paths on a narrow terminal
- **WHEN** a 64-column display shows two resources with a long common prefix
- **THEN** the collapsed rows show their distinct file names or suffixes and their success or failure status.

#### Scenario: Large tool output is reconstructed from fragments
- **WHEN** a skill tool output exceeds the inline history limit and all its fragments are restored
- **THEN** the reconstructed tool retains the original structured kind, requested identity, resource and outcome.

#### Scenario: Qualified names and failed or unpublished loads
- **WHEN** two namespaces provide the same short skill name, or the loader rejects a request or cancels an unpublished group member
- **THEN** terminal rows retain their distinct requested identities, and the failed or cancelled load exposes the corresponding outcome and reason.

### Requirement: Live subagent launch does not reread parent history

Pager SHALL establish the live child route, task prompt, effective workspace and worktree state from the published canonical spawn details without reading the parent Timeline on its event loop. A newly published child without inherited display history SHALL accept its first live input without opening child history. Child control publication and first-prompt admission retain their existing order.

#### Scenario: Ordinary child launches in a long conversation
- **WHEN** Shell publishes a new child or a context fork with no inherited display history before the first child prompt
- **THEN** Pager creates the child view with its published task and workspace, without a synchronous parent or child history read.

#### Scenario: Derived or historical child has earlier presentation
- **WHEN** a derived child inherits a transcript or Pager is reconstructing an existing child
- **THEN** its previous presentation remains available in order, and an omitted live detail does not classify historical child state as an empty transcript.

### Requirement: Live resumed child history loads without blocking interaction
Pager SHALL project a live resumed child's immutable inherited transcript off the interface thread while the parent, child and siblings remain interactive. The inherited display precedes the live tail and SHALL be installed once for the matching child binding.

#### Scenario: Live output arrives while inherited history is being read
- **WHEN** a newly resumed child receives its first prompt, produces output or finishes before its inherited display is ready
- **THEN** the live updates remain available and retain their identities and order when the inherited prefix is installed.

#### Scenario: Child binding retires or history fails
- **WHEN** a delayed inherited history result arrives after the owning view is retired or the journal cannot be read
- **THEN** another binding cannot acquire the result and a read error leaves the child's live output available with a retry path.

### Requirement: An open primary session recovers from a missing runtime handle

Pager SHALL start one ordinary in-place session load for the bound primary session when a current user prompt or model selection receives Shell's pre-admission invalid-params rejection tagged `error_kind=session_not_resident`. It SHALL retain recoverable input for explicit retry and surface load failures. A stale response, other application error, or child control failure SHALL NOT initiate a replacement root load.

#### Scenario: A long-lived tab outlives its actor
- **WHEN** Shell rejects the current prompt or model request for the open primary session because its handle is absent
- **THEN** Pager loads the same session and cwd through its existing replay window, preserves the rejected draft when applicable and does not automatically submit that input again.

#### Scenario: An already recovering or changed view receives a rejection
- **WHEN** a rejection belongs to an obsolete prompt, control token or different session, or the matching view is already reloading
- **THEN** Pager does not start another load for that result.

#### Scenario: Session info is unavailable
- **WHEN** Shell returns a session-info status with no display payload
- **THEN** Pager displays that lookup outcome and the reported reason when present; malformed payloads remain errors.

### Requirement: Extensions modal inline scope chooser and live status refresh
终端交互界面的 `/mcps`、`/skills` 与 `/hooks` 弹窗在切换条目启用状态时 SHALL 弹出轻量级内联作用域选择提示，展示完整快捷提示（`s this session only`、`g global (save to config)`、存在会话覆盖时追加 `r reset to global`、以及 `Esc cancel`，窄屏时在多行页脚自动折行避免截断），并在列表行明确区分会话级与全局级来源徽标；同时界面 SHALL 响应运行时后台 MCP 进度和热重载推送事件自动刷新顶部状态芯片与已打开弹窗。

#### Scenario: 切换 MCP server 时选择仅当前会话或全局生效
- **WHEN** 用户在 `/mcps` 弹窗中选中某个 MCP server 并按 `Space`
- **THEN** 弹窗展示完整作用域选择提示（`s this session only`、`g global (save to config)`、`Esc cancel`，存在会话覆盖时含 `r reset to global`），按下 `s` 仅修改当前会话内存覆盖并显示会话来源徽标，按下 `g` 落盘到配置文件并清除会话覆盖徽标。

#### Scenario: Hooks 分组头在折叠与展开状态下提供一致的分组操作
- **WHEN** 用户在 `/hooks` 弹窗中选中任意 hook 来源分组头行（无论当前处于折叠或展开状态）
- **THEN** 按 `Space` 打开该分组全部 hooks 的作用域选择提示，按 `x` 触发该 hook 来源目录的移除确认，按 `Enter`/`e` 切换该分组的展开与折叠状态。

#### Scenario: 后台 MCP 连接与热重载自动更新界面
- **WHEN** 后台 MCP server 完成连接或外部配置文件热重载完成
- **THEN** 顶部状态栏实时更新 `MCP (connected/total)` 并在全部定型后自动隐藏，已打开的扩展弹窗与模型目录自动同步最新状态而无需手动关闭重开。

### Requirement: Off-thread paged transcript projection and multi-view session synchronization
终端交互界面在收到 `SessionLoaded` 控制快照后 SHALL 立即结束加载态并允许用户输入，同时将 `Latest` 历史页与时间线目录的获取、以及 `TranscriptProjection` 构建与 `prepare_source_line_widths` 字素行宽计算全部放在后台工作线程完成，再通过保位前缀合并写入 `ScrollbackState`；滚动接近视窗边界或点击右侧时间线未加载节点时 SHALL 异步按需拉取 `Before`/`After`/`Around` 历史页并保持当前滚动锚点与并发到达的实时尾部消息不丢失；切换多会话视图时界面 SHALL 同步运行时焦点并按精确 `session_id` 派发控制/提示词与消费实时事件。

#### Scenario: 会话加载完成即刻可交互且正文离主线程按需补页
- **WHEN** 用户打开包含超出单页上限历史消息的会话，并在加载完成后向上滚动至视窗顶部附近或点击右侧时间线中的较早轮次
- **THEN** 控制栏与输入框在控制快照到达时即刻就绪，最新一页正文在后台线程完成投影与行宽预计算后无缝合入且不丢弃期间到达的实时消息；触顶触发 `Before` 补页并保持当前视觉锚点稳定，点击未加载时间线节点触发 `Around` 跳转并显示完整目录总数与悬停预览。

#### Scenario: 多会话视图间切换保持事件与输入严格隔离
- **WHEN** 用户同时打开父会话与 `/fork` 子会话并在视图间来回切换
- **THEN** 每次切换同步运行时焦点，每个视图发出的提示词、取消、模型/行为切换与扩展覆盖均携带精确 `session_id`，且两个会话并发产生的流式输出与状态更新仅更新各自的 `AgentView`。

### Requirement: Active scrollback reflects virtual history paging state
主会话对话区在虚拟历史分页窗口处于初始加载或存在未加载历史页时 SHALL 明确呈现对应状态，不得在初始历史加载期间误显示空会话 Logo。

#### Scenario: Initial history page is still loading
- **WHEN** `history_latest_pending` 为 true 且当前 scrollback 尚未填充条目
- **THEN** 主对话区显示加载提示（而非空会话世界树 Logo），待首屏历史到达后切换为实际历史条目。

#### Scenario: Older history exists above the resident window
- **WHEN** 虚拟历史窗口 `has_older` 为 true（或正在拉取更早一页）
- **THEN** 主对话区顶部展示非侵入式的历史边界/加载提示，且用户点击底边居中 `▼`（当 `has_newer` 为 true 或未在底部时）可返回最新对话尾部。

### Requirement: Wrapped diff lines preserve syntax highlighting and display width
单栏与双栏 Diff 块在行内容超过可用显示宽度折行时 SHALL 保留原有语法高亮样式并按 Unicode 显示宽度折行，不得整体退化为单色纯文本或因 CJK 宽字符溢出列宽；单栏 Diff SHALL 显示显式 `+`/`-` 标记并在折行续行显示续行符。

#### Scenario: Wide syntax-highlighted diff line with CJK wraps
- **WHEN** 带 syntect/hunk 语法高亮且含中文或宽字符的 Diff 行宽度超过可用内容列宽
- **THEN** 每个折行分段均保留对应区间的语法高亮前景色，折行边界按 `UnicodeWidth` 计算不超宽，续行槽位展示续行符而非空白误导为新行。

### Requirement: Failed and halted session events carry semantic accent rails
`TurnFailed`、`RetryFailed`、`ModelUnavailable` 与 `TurnHalted` 等异常/中止会话事件 SHALL 通过错误或警告语义色的左侧彩条与图标与正常耗时事件区分。

#### Scenario: Turn failure renders in scrollback
- **WHEN** 对话流中插入 `TurnFailed`、`RetryFailed` 或 `ModelUnavailable` 事件
- **THEN** 该块带 `accent_error` 左侧彩条与错误图标，`TurnHalted` 带 `warning` 左侧彩条，不与普通 `Worked for Xs` 样式混淆。

### Requirement: Focused empty prompt shows placeholder and compact scroll marker stays visible
空输入缓冲区在聚焦态下 SHALL 保持柔和占位文案可见；紧凑模式下（`prompt_gap == 0`）底边居中 `▼` 回底指示器 SHALL 不被输入框顶边框覆盖擦除。

#### Scenario: Empty prompt receives focus
- **WHEN** 主输入框或行内评论输入框内容为空且处于聚焦状态
- **THEN** 占位文案以低饱和度样式显示在光标下方/之后，用户键入首个字符后立即消失。

#### Scenario: Scrolled up in compact viewport
- **WHEN** 终端处于紧凑模式（`prompt_gap == 0`）且对话区未处于底部
- **THEN** 居中 `▼` 回底指示器在完整帧绘制后保持可见且鼠标点击命中有效，不被输入框 `╭─╮` 顶框覆盖。

### Requirement: Leader key menu preserves core controls and exposes v3 actions
`Ctrl+X` 领航条 SHALL 保持无框克制字重层次，第一行完整保留可用核心项（`M Model`、`A Agent`、`E Effort`、`P Permission`、`B Behavior`），第二行提供 `F Fork`、`T Trajectory`、`/` `Find`（支持非 Vim 模式直达对话搜索）及会话管理项，且各热键对应执行动作可达。

#### Scenario: Invoking v3 actions from Ctrl+X leader
- **WHEN** 用户在非子 Agent 会话中按下 `Ctrl+X` 后按 `f`、`t` 或 `/`
- **THEN** 分别触发 `/fork`、`/trajectory` 或打开对话区搜索；原有 `m`/`a`/`e`/`p`/`b`/`x`/`c`/`d`/`Esc` 行为保持不变。

### Requirement: Modal backdrop dimming attenuates both foreground and background colors
统一模态窗体 SHALL 使用圆角边框并对底层内容执行同时压暗前景色与非底色背景色的遮罩，避免高饱和 Diff 或高亮条穿透弹窗干扰视觉焦点；Plan 评论态聚焦输入框时 SHALL 将上方计划预览置为失焦降亮态。

#### Scenario: Modal opens over colored diff scrollback
- **WHEN** 模态窗覆盖在包含红绿 Diff 背景的对话区之上
- **THEN** `dim_area` 将底层单元格的前景色与非 `bg_base` 背景色同步向 `bg_base` 混合收敛，模态窗自身使用圆角边框保持清晰前景。

### Requirement: Slash command dropdown aligns triggers left and displays restrained right-side taxonomy
斜杠指令补全下拉列表 SHALL 将 `/command` 触发词作为第一主列严格左对齐，选中态仅通过行底色与文字字重区分且不插入造成文字位移的前置符号；命令分类 SHALL 收敛为 `session`、`config`、`inspect`、`action` 四类（非内置来源直接展示 `skill`、`plugin` 而不重复打标），并以低对比淡灰文字置于右侧副列，在窄屏下优先隐藏右侧分类以保全 `/command` 完整可读。

#### Scenario: Standard width slash dropdown alignment
- **WHEN** 用户在输入框键入 `/` 打开补全下拉列表且可用宽度充足（≥ 56 列）
- **THEN** 所有行的 `/command` 起始列完全对齐，右侧显示淡灰小写分类或外部来源标签（无全大写亮蓝前缀、无 `❯` 选中前缀），`/docs` 描述文案使用 Grow 品牌名称。

#### Scenario: Narrow width slash dropdown degradation
- **WHEN** 斜杠下拉列表可用宽度收窄至 `< 56` 列或 `< 34` 列
- **THEN** 优先隐藏右侧分类标签、其次折叠描述列，确保 `/command` 触发词保持完整可见且不溢出边界。

### Requirement: Scrollback notices and transient toasts share a unified semantic presentation grammar
滚动区 `NoticeBlock` 与瞬态 Toast SHALL 遵循克制单色与语义色彩分离原则，废弃 `CONTROL`/`LIFECYCLE`/`NOTICE`/`COMMAND`/`COORDINATION`/`SUBAGENT` 等全大写技术日志前缀，并与 `SessionEventBlock` 统一严重度视觉语法。

#### Scenario: Routine control or lifecycle milestone renders quietly
- **WHEN** 对话流中写入普通状态变更、命令回执或回合完成里程碑（`NoticeTone::Info` / `Success`）
- **THEN** 不显示 `CONTROL`、`LIFECYCLE`、`NOTICE`、`COMMAND` 等全大写前缀，也不在回合完成提示中暴露内部 `prompt_id`，改以克制中性微标（`·` / `✓`）呈现。

#### Scenario: Notice errors and warnings share semantic accent rails with session events
- **WHEN** 对话流中写入 `NoticeTone::Error` 或 `NoticeTone::Warning` 的 `NoticeBlock`（含配置切换失败、命令拒绝、子代理协同失败或限流中止）
- **THEN** 错误块显示 `accent_error` 左侧彩条与粗体 `✗ ` 图标，警告块显示 `warning` 左侧彩条与粗体 `! ` 图标，正文使用主色可读样式，带详情时保持可折叠展开。

#### Scenario: Transient toasts use neutral info and accurate semantic tones
- **WHEN** 界面触发瞬态 Toast（常规提示、复制成功、等待确认警告或保存/渲染失败错误）
- **THEN** `NoticeTone::Info` 使用中性次级灰白而非高饱和蓝色，失败/警告/成功类 Toast 分别映射到 `Error`/`Warning`/`Success` 语义色与前缀图标。

### Requirement: Trajectory viewer launch binds strictly to the addressed session
`Effect::LaunchTrajectory` SHALL launch the trajectory viewer for the explicit `session_id` carried by the effect rather than falling back to the globally focused session.

#### Scenario: Launching trajectory from a non-focused or multi-session view
- **WHEN** a user triggers `/trajectory` or `Ctrl+X T` on a session
- **THEN** `RuntimeController::start_trajectory_viewer_for(Some(session_id))` is invoked with that exact session identifier.

### Requirement: Converged Grow v3 slash command catalog eliminates v2 leftovers and duplicate entry points
The Pager builtin slash command catalog SHALL remove retired v2 commands, workflow entry points, and memory entry points (`/release-notes`, `/remember`, `/memory`, `/flush`, `/dream`, `/share`, `/announcements`, `/workflow`, `/workflows`, `/workflow-run`) and converge overlapping entry points into orthogonal namespaces including `/permission`, `/behavior`, `/plan [view|<prompt>]`, `/goal`, `/resume [query|--prompts]`, `/usage [context]`, `/info`, `/extensions [mcps|skills|hooks]`, `/help [shortcuts]`, `/dashboard` (renamed from `/agents`), and `/settings` (absorbing `/compact-mode`, `/timestamps`, `/vim-mode`). Pager SHALL also expose `/mcps`, `/skills` and `/hooks` as direct commands for the corresponding Extensions tabs.

#### Scenario: Converged commands route sub-arguments to their unified targets
- **WHEN** a user invokes `/usage context`, `/info`, `/plan view`, `/help shortcuts`, `/extensions mcps`, `/extensions skills`, `/extensions hooks`, `/resume --prompts`, or `/resume <query>`
- **THEN** each command dispatches the corresponding modal tab, preview, search, or workspace action with argument completion, while retired duplicate or removed top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflow`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`, `/agents`, `/release-notes`, `/remember`) and the removed `/usage info` sub-argument are no longer registered or accepted.

#### Scenario: Extensions modal stays accessible independently of legacy plugin flags
- **WHEN** a user invokes `/extensions` (including `mcps` or `skills`)
- **THEN** the Extensions modal opens without being silently swallowed by legacy `disable_plugins` gating.

#### Scenario: Open a specific Extensions tab directly
- **WHEN** a user completes and runs `/mcps`, `/skills` or `/hooks` in fullscreen, inline or minimal mode
- **THEN** the menu offers the builtin and execution opens the same tab as the corresponding `/extensions` argument without starting a model turn.

#### Scenario: A local Skill shares a tab command name
- **WHEN** the command catalog refreshes with a local Skill named `skills`
- **THEN** `/skills` still opens the Skills tab and the Skill remains available as `/local:skills`.

### Requirement: Cross-session memory subsystem is removed from Grow v3
Grow v3 SHALL NOT expose cross-session memory storage, tools, CLI subcommands/flags, prompt remember mode, or memory slash/UI entry points.

#### Scenario: No memory CLI, runtime tool, or TUI entry point exists
- **WHEN** Grow starts via CLI or TUI
- **THEN** `grow memory`, `--experimental-memory`, `--no-memory`, `/remember`, `/memory`, `/flush`, `/dream`, `# ` remember prompt mode, and `memory_search` / `memory_get` / `memory_write` tools are absent.

### Requirement: User-facing storage locations reflect the tiered Grow home layout
CLI and TUI diagnostics, draft recovery, clipboard fallback, disk usage reporting (`grow du`), and update downloads SHALL target the tiered `$GROW_HOME/{bin,state,cache,logs}` paths without creating stray files in `$GROW_HOME` root.

#### Scenario: Read-only grow doctor and grow du leave clean GROW_HOME untouched
- **WHEN** a user runs `grow doctor` or `grow du` against an empty or missing `$GROW_HOME`
- **THEN** neither command creates `state/`, `cache/`, `logs/`, or `bin/` subdirectories on disk.

### Requirement: Native Solaris `ask_user` schema and queued concurrent interactions
Pager SHALL parse Solaris's native `ask_user` payload (`question`, `options`, `multiSelect`), queue concurrent runtime `AskUser` interactions (`local_kind.is_none()`) sequentially without discarding, fabricating answers, or pushing a displacement notice, displace any open client-local question modal (`local_kind.is_some()`, such as `/fork`, `/new`, `/doctor` fix, `ProjectSelect`, or `AdvisoryReply`) while preserving its `stashed_prompt` and recording a lifecycle notice explaining why the local modal closed, register subagent metadata before rendering permission provenance, and display queue depth (`[1/N pending]`) when multiple approvals are queued.

#### Scenario: Concurrent ask_user and tool approvals preserve every interaction
- **WHEN** two runtime interactions arrive concurrently from the root or child conversations while the first runtime `AskUser` is active
- **THEN** the first runtime `AskUser` remains active, the second `AskUser` preserves all options and queues sequentially in `question_queue` without synthetic cancellation answers or a displacement notice, and `PermissionView` shows the pending queue count and accurate subagent label.

#### Scenario: Incoming runtime ask_user displaces an open local /fork modal
- **WHEN** a client-local `/fork` modal (`LocalQuestionKind::Fork`) is open and a runtime `InteractionPrompt::AskUser` arrives
- **THEN** Pager replaces the local modal with the runtime `AskUser` immediately, preserves the local modal's `stashed_prompt`, and appends a lifecycle `RenderBlock::Notice` stating `"/fork cancelled because another question opened."`.

### Requirement: Runtime session hard limits control
`RuntimeController` 与 Pager SHALL 提供运行期会话硬上限检查与调整入口（`update_session_limits_for`、`session_limits_for` 与 `/limits`），封装 Solaris `Session::update_limits` 支持的 8 项正整数（`>= 1`）上限字段（`max_session_tokens`、`max_turn_steps`、`max_turn_model_calls`、`max_turn_tool_calls`、`turn_duration_ms`、`max_queued_inputs`、`stream_idle_timeout_ms`、`tool_execution_timeout_ms`）。该接口 SHALL 拒绝非正整数或未知键名，持久化生效于会话并在 `/fork` 与 `/rewind` 间保留，且 SHALL 与可重置的软性 Goal 预算保持严格解耦。

#### Scenario: 在会话中查询并调高硬上限
- **WHEN** 用户在活跃会话中执行 `/limits max_turn_steps=60 max_session_tokens=500000`，随后执行 `/limits`
- **THEN** 运行时校验各值 `>= 1` 并调用 Solaris `Session::update_limits` 持久生效，并将更新后的上限映射镜像于会话元数据；查询 `/limits` 展示当前生效的硬上限列表。

#### Scenario: 拒绝零值或未知上限字段
- **WHEN** 用户执行 `/limits max_turn_steps=0` 或 `/limits unknown_limit=10`
- **THEN** 解析或校验立即拒绝并返回清晰错误说明（提示 `Session::update_limits` 仅接受正整数且不支持清空键），不写入会话日志。

### Requirement: Legacy and IME terminal encodings open the Agent Dashboard via `Ctrl+\`
Pager SHALL canonicalize terminal encodings of `Ctrl+\` and `Ctrl+]` before action lookup so `Ctrl+\` reliably toggles the Agent Dashboard and `Ctrl+]` cycles sessions across non-Kitty terminals and IME layouts. Specifically, `KeyboardNormalizer` SHALL map raw C0 `\u{001c}` / `\u{001d}`, macOS Chinese IME `Ctrl+、`, crossterm legacy Unix `0x1D` (`Ctrl+5` → `Ctrl+]`), and crossterm legacy Unix `0x1C` (`Ctrl+4` → `Ctrl+\`, except on local macOS VS Code family where `ToggleQueue` owns `Ctrl+4`).

#### Scenario: Legacy Unix terminal sends 0x1C for Ctrl+\
- **WHEN** a non-VS-Code terminal without Kitty Keyboard Protocol sends `0x1C` (parsed by crossterm as `Ctrl+4`) while viewing an agent or welcome screen
- **THEN** `KeyboardNormalizer` canonicalizes it to `Ctrl+\` and dispatches `Action::OpenDashboard`.

#### Scenario: Chinese IME under KKP sends Ctrl+、 for physical Ctrl+\
- **WHEN** a terminal sends `KeyCode::Char('、')` with `KeyModifiers::CONTROL`
- **THEN** `KeyboardNormalizer` canonicalizes it to `Ctrl+\` and dispatches `Action::OpenDashboard`.

### Requirement: Live session title generation updates the terminal window title
`RuntimeController` SHALL emit `RuntimeEvent::SessionTitleUpdated` whenever a session's title is established or renamed, and Pager SHALL update `generated_session_title` (and `display_name` on manual rename, including cold resume via `SessionRuntimeSnapshot.manual_title`) so `TitleManager` and all session-resume surfaces (TUI `/resume` picker, `/resume` extended search, CLI `grow --resume` / `grow --continue`, `grow sessions`, Dashboard, `/info`, and startup terminal title) agree on the active session's title instead of falling back to `"New session"` or `"Untitled session"`. Empty sessions without a real title SHALL omit the placeholder `"Untitled session"` from `generated_session_title` and `/info`, SHALL NOT appear as `"New session"` entries in TUI `/resume` or extended search, and SHALL emit `title = None` in inactive roster projections. On the first non-empty user prompt OR first active Goal objective (`/goal set`, active `set_goal_for`, or model `create_goal`) of an untitled session, `RuntimeController` SHALL immediately persist and publish a sanitized fallback title derived from that text and asynchronously run a tool-free Solaris sideband request (`purpose = "session_title"`, structured JSON schema) to refine, persist, and publish the title via serialized title-only partial merge-patches unless the user manually renames the session first. Image-only prompts SHALL record their display summary in `last_prompt` so the session remains visible in `/resume` and Dashboard without consuming the semantic LLM title slot.

#### Scenario: First prompt replaces empty title and refines via sideband
- **WHEN** a user sends the first prompt in a new session
- **THEN** `RuntimeController` immediately persists via title-only merge-patch and emits `RuntimeEvent::SessionTitleUpdated` with a prompt-derived fallback title and asynchronously persists and emits a concise LLM-generated title (unless a manual rename occurred), keeping the terminal title and TUI `/resume` title identical.

#### Scenario: Active Goal-started session without a prior user prompt generates and persists a session title
- **WHEN** a user starts an untitled session via `/goal set <objective>` or the model creates a Goal via `create_goal` before any plain user prompt has titled the session
- **THEN** `RuntimeController` immediately persists a fallback title derived from the Goal objective, emits `RuntimeEvent::SessionTitleUpdated`, and asynchronously refines and persists the title via `run_session_title`, so both the terminal window title and TUI `/resume` display the generated session title instead of `"New session"`.

#### Scenario: Non-active Goal updates do not trigger background title generation
- **WHEN** `set_goal_for` is invoked with a `Paused`, `Completed`, or `Blocked` Goal (such as `/goal pause` or `CancelTurn { pause_goal: true }`) on an untitled session
- **THEN** `RuntimeController` SHALL NOT consume `title_generation_claimed` or spawn a `run_session_title` LLM request.

#### Scenario: Manual session rename overrides auto-generated title
- **WHEN** a user renames an open session via `rename_session`
- **THEN** `RuntimeController` sets `manual_title = true`, serializes a title-only partial merge-patch (`title` + `manualTitle`) under the per-session title persistence mutex, emits `RuntimeEvent::SessionTitleUpdated { is_manual: true }`, and subsequent background title generation SHALL NOT overwrite the manual title or concurrent non-title metadata such as `goal_state`.

#### Scenario: Manual session rename survives cold snapshot resume without clobbering live renames
- **WHEN** a manually renamed session is resumed via `SessionRuntimeSnapshot`
- **THEN** `SessionRuntimeSnapshot` carries `manual_title: true` and Pager's `apply_snapshot_to_agent` restores `display_name` when `agent.display_name` is `None`, while never overwriting an already-set local `display_name`.

#### Scenario: Empty untitled sessions do not pollute resume picker, extended search, or inactive dashboard rows while image-only sessions remain visible
- **WHEN** an opened session has no persisted title, no Goal objective, and no recorded prompt
- **THEN** `session_list_entry_to_picker_entry` and `Effect::DeepSearchSessions` omit it from TUI `/resume` (falling back to global scope when no titled sessions remain in the current directory), `session_list_entry_to_roster` emits `title = None` so inactive empty sessions are hidden from the Dashboard, `/info` omits `"Untitled session"`, and a session with an image-only prompt records its display summary in `last_prompt` so it remains discoverable while keeping semantic title generation available for a subsequent text prompt.

### Requirement: Authoritative session recap gating prevents duplicate and stale recaps
`RuntimeController` and Pager SHALL enforce authoritative recap gating and correlation so automatic return-from-away recaps never duplicate on the same session state, never land after newer user input, and render as concise plain-text one-line summaries generated via tool-free Solaris sideband (`purpose = "recap"`). Automatic recaps SHALL require at least 3 completed main turns, strictly more completed main turns than the last committed recap (manual or auto), and at least 3 minutes elapsed since the last completed main turn; concurrent recaps SHALL be rejected via single-flight serialization; recaps whose `recap_epoch` advanced during generation or whose `away_period_id` is stale or whose target agent is no longer idle SHALL be dropped without display.

#### Scenario: Repeated away periods without new turns do not duplicate auto recap
- **WHEN** an automatic recap has already been committed for the current completed main turn count and the user later leaves and returns without completing a new main turn
- **THEN** the runtime auto-recap gate suppresses generation and no second `◆ Recap` block is appended.

#### Scenario: Stale or late auto recap is dropped
- **WHEN** an automatic recap completes after a newer away period began, after a new prompt bumped `recap_epoch`, or after the session ceased to be idle
- **THEN** the recap is discarded and not appended to scrollback.

### Requirement: Goal detail overlay supports click-to-copy for the current objective and completion report
Pager 的顶栏 Goal 详情窗口 SHALL 提供可点击的复制入口与对应键盘快捷键，允许用户在所有 Goal 状态（含 Active、Paused、Blocked、BudgetLimited 及 Complete）一键复制当前 Goal 的原始目标文本，并在 Complete 且存在归档完成报告时支持一键复制完成报告原文。复制触发后 SHALL 通过共享剪贴板通路写入，并在详情窗口内可见展示复制反馈 toast，不被弹窗背景遮挡。

#### Scenario: Click copy on a completed Goal detail overlay
- **WHEN** 用户在 `Complete` 状态下展开顶栏 Goal 详情窗口并点击 `[Copy goal]` 或 `[Copy report]`
- **THEN** 分别将未引入折行噪声的当前 Goal 目标原文或归档完成报告原文写入共享剪贴板，并在详情窗口内展示复制结果 toast。

#### Scenario: Click copy on an active or stopped Goal detail overlay
- **WHEN** 用户在 `Active`、`Paused`、`Blocked` 或 `BudgetLimited` 状态下展开顶栏 Goal 详情窗口并点击 `[Copy goal]`（窄屏下为 `[Copy]`）或按 `c` / `y`
- **THEN** 将当前 Goal 的原始目标文本写入共享剪贴板并展示复制反馈，窗口保持打开且既有滚动与关闭交互不受影响。

#### Scenario: Keyboard copy shortcut for completed report
- **WHEN** 用户在包含归档完成报告的 `Complete` Goal 详情窗口按下 `r`
- **THEN** 将归档完成报告原文写入共享剪贴板并展示复制反馈；在未完成或无归档报告时按 `r` 不覆盖剪贴板。

### Requirement: Pager exit drains cleanup and lag recovery reconciles snapshot and history
Exiting Pager from runtime-drained effects MUST run post-loop draft checkpointing and notification shutdown, lag recovery MUST reconcile both runtime snapshots and latest transcript history, and Hashline/`write` tools MUST map to their semantic `ToolKind` and edit approval layout.

#### Scenario: Runtime slow-observer reconnect emits a fresh snapshot
- **WHEN** the Solaris `WatchStream` disconnects with `slow-observer` and reconnects
- **THEN** the runtime emits a fresh `RuntimeEvent::Snapshot` for the session so observers reconcile missed lifecycle updates

#### Scenario: Hashline and write tools classify accurately for rendering and approval
- **WHEN** Pager inspects tool names `write`, `GrowHashline:hashline_read`, `GrowHashline:hashline_edit`, and `GrowHashline:hashline_grep`
- **THEN** they map to `Edit`, `Read`, `Edit`, and `Search` respectively, and `write`/`hashline_edit` render edit approval affordances

### Requirement: Pasted image submission does not display a recurring draft-recovery toast
Submitting a prompt or interjection containing pasted images MUST retain RAM-only draft tracking and structured diagnostics without displaying a recurring `"Image drafts cannot be restored..."` toast notification.

#### Scenario: User submits a prompt with pasted images
- **WHEN** the user submits a prompt or mid-turn interjection containing one or more pasted images
- **THEN** Pager marks the prompt input as RAM-only and logs the memory-only checkpoint event, without emitting a toast warning about image draft restoration

### Requirement: Subagent metadata updates titles live and on snapshot hydration
`grow-runtime` MUST enrich `SubagentEntry` with the child conversation's resolved `profile_id`, concise `description`, `initial_prompt`, and `model`, and MUST emit `RuntimeEvent::SubagentUpdated` upon child conversation observation and lifecycle transitions; Pager MUST upgrade existing placeholder subagent metadata and parent `SubagentBlock` entries in place.

#### Scenario: Live child conversation starts streaming
- **WHEN** a child conversation spawns and emits watch events (`conversation_state`, `turn_started`, or streaming deltas)
- **THEN** `grow-runtime` emits `RuntimeEvent::SubagentUpdated` with the child's `profile_id`, derived single-line `description`, `initial_prompt`, and `model`, and Pager updates the Subagents pane row, child view header, and parent scrollback `SubagentBlock` away from the raw `conv_<id>` placeholder

#### Scenario: Placeholder subagent receives authoritative metadata later
- **WHEN** a subagent view was initially created from a live event before metadata arrived and subsequently receives `RuntimeEvent::SubagentUpdated` or `RuntimeEvent::Snapshot`
- **THEN** Pager upgrades `subagent_type`, `description`, `model`, and `prompt` in place and marks the parent `SubagentBlock` dirty for redraw

### Requirement: Parent-to-subagent initial prompt renders as a distinct delegated prompt block
Child conversations MUST render the initial prompt delegated by their parent conversation as a distinct delegated user-prompt block (accent stripe, `Delegated from <parent>` header, elevated prompt band, foldable and copyable) across both live execution and history replay without duplication. Multi-line delegated prompts SHALL default to a compact two-line collapsed layout: a header carrying a `▸` disclosure indicator and the exact hidden visual line count (`· +N lines`), followed by a single-line body preview; expanded foldable delegated prompts SHALL display `▾` in the header and all body lines, while single-line non-foldable delegated prompts SHALL display `↳` without a fold count.

#### Scenario: Opening a live running subagent shows its delegated task prompt
- **WHEN** `RuntimeEvent::SubagentUpdated` or `RuntimeEvent::Snapshot` delivers a child conversation's `initial_prompt`
- **THEN** the child scrollback displays a delegated `UserPromptBlock` at the top of the transcript before assistant output, and subsequent refreshes with the same child identity do not duplicate the block

#### Scenario: Replaying a Solaris v3 child conversation preserves the delegated prompt styling
- **WHEN** Pager projects a child conversation from a Solaris v3 `journal.jsonl` (`changes` batch format) via seed-history or offline transcript replay
- **THEN** the child's opening user message is parsed and rendered as a delegated `UserPromptBlock` carrying the same stable identity so prepending seed history never duplicates the live block

#### Scenario: Long delegated prompt collapses to header disclosure plus one preview line
- **WHEN** a child conversation receives a multi-line delegated prompt
- **THEN** its default collapsed layout occupies 2 content lines (header `▸ Delegated from <parent> [→ <agent>] · +N lines` and 1 body preview line), and toggling expansion switches the header to `▾` and reveals the full prompt text.

### Requirement: Dispatched subagents annotate their agent when distinct from the main agent
When a child conversation runs under a specialized or custom agent profile distinct from the parent's active agent, `grow-runtime` MUST preserve the canonical agent name and Pager MUST display it across the Subagents pane, child view header, child session `agent_name`, parent `SubagentBlock::started`, and the child's delegated prompt header.

#### Scenario: Main agent delegates to a different subagent profile
- **WHEN** the main conversation (`grow` or `orchestrator`) spawns a child conversation using a distinct agent such as `explore` or `software-engineering/software-architect`
- **THEN** `SubagentBlock::started` includes the agent identity, the child view binds `session.agent_name` to that agent, the Subagents pane and child header display the agent label, and the child's delegated prompt header annotates `→ <agent>`

### Requirement: Admitted mid-turn steer interjections and drained queued prompts render in scrollback
When `grow-runtime` durably accepts a mid-turn steer interjection (including while orchestrator is waiting on subagents) or drains a queued draft at an idle boundary, it MUST emit `RuntimeEvent::UserPromptAccepted`, and Pager MUST render the corresponding user prompt block in scrollback without cancelling in-flight tool calls.

#### Scenario: User interjects while orchestrator waits on subagents
- **WHEN** a foreground turn has an active tool call (such as `conversation_observe`) and the user sends a mid-turn interjection (`SendInterject` or queue `Send now`)
- **THEN** `grow-runtime` emits `RuntimeEvent::UserPromptAccepted` with `is_interjection: true` upon steer acceptance, and Pager appends a `UserPromptBlock::interjection` to scrollback while keeping the in-flight tool call tracked until its completion update arrives

#### Scenario: Queued draft auto-drains after a turn completes
- **WHEN** a queued draft in `DraftQueue` is submitted by `drain_next_ready_draft_if_idle`
- **THEN** `grow-runtime` emits `RuntimeEvent::UserPromptAccepted` with a stable `message_id` and Pager appends the prompt once to scrollback

### Requirement: Session usage status omits misleading pending prefix
The top-right session usage status indicator SHALL display compact token and cache metrics (`<tokens> tok · <cache>`) without prepending a `"pending · "` state label during active turns or running child conversations.

#### Scenario: Active turn renders clean usage metrics without pending label
- **WHEN** a primary session is actively running a turn or has running child conversations
- **THEN** the top-right status slot displays token and cache usage (preserving `≥` and `~` telemetry qualifiers only when usage or cache data is incomplete) without a `"pending · "` prefix

### Requirement: Runtime projects Solaris built-in tool inputs and outputs
`grow-runtime` SHALL populate `RuntimeEvent::ToolCallState.raw_input` and `raw_output` from Solaris `session.tool_value(&call_ref)` (`prepared` / `rawArguments`, `receiptContent` / `output` / `result`) whenever `LiveToolGateState` does not hold cached host-tool I/O, and transcript replay SHALL parse structured JSON tool results when available.

#### Scenario: Solaris native control tool emits structured input and output
- **WHEN** Solaris executes a native reserved tool such as `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `load_skill`, or `search_skills`
- **THEN** `grow-runtime` projects its structured arguments into `raw_input` and its structured receipt into `raw_output` on `RuntimeEvent::ToolCallState`

### Requirement: Solaris SDK system control primitives render as system actions distinct from ordinary tools
Pager SHALL classify Solaris SDK control primitives and host coordination controls distinctly from ordinary domain tools:
- `task_board` and `conversation_spawn` SHALL be suppressed from scrollback tool rows because TodoPane and Conversation lifecycle rows own their presentation.
- `conversation_observe` SHALL be suppressed from scrollback tool rows and, when `wait: true`, SHALL surface as a parkable `WaitingReason::ConversationObserve` status naming resolved target conversations (`Waiting on <subject>…` or `Waiting on conversations…`); when `wait` is false or omitted, it SHALL NOT surface a blocking wait.
- Explicit cross-conversation and SDK control actions (`conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_consulted`, `worktree_land`, `search_skills`, `recall_context`, `read_artifact`) SHALL render as visually distinct system actions (`accent_system` styling, human-readable verbs, resolved target conversation labels) excluded from ordinary `"Running N tools"` verb-group collapsing.
- `load_skill`, `search_tools`/`search_tool`, `use_tool`, and `ask_user` SHALL map directly by canonical tool name without requiring legacy v2 `raw_input.variant` tags, and live tool updates SHALL NOT re-emit duplicate `ToolCall` starts for already-tracked or suppressed calls.

#### Scenario: Blocking conversation_observe displays resolved conversation wait instead of Run tool
- **WHEN** the parent conversation invokes `conversation_observe` with `{"conversationIds": ["conv_1"], "wait": true}` while `conv_1` is running as `explore` with description `Check quota parser`
- **THEN** no raw `conversation_observe` tool row is added to scrollback, and the turn status spinner displays a parkable wait naming the target conversation (`Waiting on Explore · Check quota parser…`)

#### Scenario: Cross-conversation ask and send render as distinct system actions
- **WHEN** a conversation invokes `conversation_ask` or `conversation_send` targeting a child conversation
- **THEN** Pager renders a system-styled action row (`Ask conversation → <target>` or `Send to conversation → <target>`) with structured `CommunicationBody` content and does not fold it into an ordinary `"Running N tools"` group

### Requirement: TUI eliminates v2 foreground-subagent blocking ghosts and adopts Solaris Conversation terminology
Pager SHALL NOT infer blocking foreground waits from child `is_background` flags or legacy `_meta.subagentBackground` markers, and SHALL present child lifecycle, task groups, activity summaries, and idle watcher cues using Solaris Conversation terminology (`Conversations`, `Conversation <agent> started / finished / failed / cancelled` without v2 `result delivered` copy, `N conversation(s) still running`, `Started/Running N conversations`).

#### Scenario: Running child conversation does not trigger spurious foreground wait
- **WHEN** a child conversation is spawned via `conversation_spawn` and the parent turn pauses between model events without an active blocking `conversation_observe`
- **THEN** the parent's resolved waiting reason is `WaitingReason::Model` (`Waiting for response…`), not a legacy subagent foreground block

#### Scenario: Conversation lifecycle and tasks surfaces use Conversation terminology
- **WHEN** a child conversation starts, finishes, fails, or is cancelled
- **THEN** the parent scrollback shows `Conversation <agent> started / finished / failed / cancelled` without v2 `result delivered` / `no result delivered` wording, the tasks pane groups children under `Conversations`, and the idle watcher cue reads `N conversation(s) still running`

### Requirement: Unquoted Markdown prose references require unambiguous multi-segment path boundaries
Markdown prose reference compaction SHALL NOT turn inline-code-adjacent tokens, tokens containing CJK sentence punctuation, or single-segment `/...` strings into compacted `file://` hyperlinks.

#### Scenario: Slash immediately following inline code in Chinese prose stays plain text
- **WHEN** Markdown renders `` `arraylength`/数组读取）开始，它是其中最小且依赖已满足的一项。你希望我先补上述 OpenSpec ``
- **THEN** the `/` and following Chinese clause render as ordinary unlinked text without losing `/` or applying link styling.

#### Scenario: Multi-segment absolute paths still compact cleanly
- **WHEN** Markdown renders a standalone long path such as `/Users/example/workspace/project/crates/codegen/markdown/src/parse.rs`
- **THEN** it compacts to its basename hyperlink as before.

### Requirement: Paginated history loads cleanly across folded main transcripts and child conversations
`AgentView` history page requests SHALL address the view's own `conversation_id` (`"main"` or child conversation ID), trigger boundary paging even when the current loaded page fits within the viewport height, and auto-fill partial `Latest` pages when verb-group folding leaves the viewport underfilled while older history remains.

#### Scenario: Child conversation scrollback pages its own conversation history
- **WHEN** a fullscreen child conversation view requests an older history page at the top boundary
- **THEN** `Effect::ReadHistoryPage` carries that child's `conversation_id` instead of `"main"`.

#### Scenario: Folded partial history page chains older pages to allow upward scrolling
- **WHEN** a resumed session loads a partial `Latest` page (`has_older == true`) whose folded content height does not exceed the viewport
- **THEN** the pager automatically fetches older pages until the viewport overflows or history is exhausted, and scrollbar top clicks continue paging older history.

### Requirement: File edit default expansion is configurable and pending edits do not stay stuck expanded
Pager SHALL expose a live-updating `edit_expanded_by_default` setting persisted to `[pager.scrollback.blocks.edit].expanded_by_default` in `$GROW_HOME/config.toml` (default `false`), and pending `Edit` tool placeholders missing `raw_input` SHALL NOT lock completed edits into `DisplayMode::Expanded`.

#### Scenario: Settled Edit respects edit_expanded_by_default = false
- **WHEN** an `Edit` tool call transitions from a pending placeholder without `raw_input` to a completed single-file edit with `edit_expanded_by_default == false`
- **THEN** the settled `Edit` entry displays collapsed to one line (and stays hidden inside a folded verb group) unless manually pinned expanded.

#### Scenario: Toggling edit_expanded_by_default updates existing unpinned edits live
- **WHEN** the user toggles `edit_expanded_by_default` in Settings
- **THEN** the setting persists to `$GROW_HOME/config.toml` and immediately expands or collapses existing unpinned `Edit` blocks across open scrollbacks.

### Requirement: ReadArtifact preserves Solaris byte-range payload, provenance, and Read-family folding
Runtime SHALL preserve Solaris `read_artifact` structured output (`artifactRef`, `text`, `nextOffset`, `totalBytes`, `done`) and resolve artifact source attribution via Solaris's zero-disk-I/O `artifact_source(...)` index across both live `WatchStream` turns and cold-reopened `read_messages_page` history without maintaining a separate process-local `artifact_sources` map. Pager SHALL render `read_artifact` with source and byte-range progress, expandable text content, and Read-family verb-group folding instead of bare cyan system rows.

#### Scenario: Consecutive read_artifact calls fold cleanly and show byte range when expanded
- **WHEN** a session executes `read_file`, multiple `read_artifact` slices, and commands in sequence
- **THEN** the `read_artifact` entries fold into the surrounding activity group (`Read N artifacts`) without breaking it, and display their zero-disk-I/O `artifact_source` provenance/ref, byte range (`start–end / total`), completion state, and readable slice text when opened.

#### Scenario: Cold-reopened read_artifact calls retain zero-disk-I/O provenance
- **WHEN** a session is reopened from disk and pages historical messages containing `read_artifact` tool calls
- **THEN** `grow-runtime` resolves provenance from Solaris `artifact_source(...)` and injects `artifactSource` so historical `read_artifact` rows show the same source label as live turns.

### Requirement: Child conversations display concise semantic titles via dispatch convention or sideband summary
Runtime SHALL accept an optional `Title: <concise title>` first-line prefix in child `conversation_spawn` prompts and otherwise run a single non-blocking tool-free sideband title summarization per child conversation, caching the concise title in session metadata and emitting `RuntimeEvent::SubagentUpdated`.

#### Scenario: Explicit Title prefix is adopted immediately without sideband call
- **WHEN** a coordinator spawns a child conversation whose prompt begins with `Title: Verify L02 static fields`
- **THEN** the child conversation's displayed description immediately uses `Verify L02 static fields`.

#### Scenario: Raw prompt without Title prefix is summarized asynchronously via sideband
- **WHEN** a coordinator spawns a child conversation with a multi-line or command-heavy prompt lacking a `Title:` prefix
- **THEN** the child initially displays a cleaned fallback preview and updates via `RuntimeEvent::SubagentUpdated` once the tool-free sideband summary completes.

### Requirement: Tool watch projection consumes Solaris v0.12.0 inline arguments, callId, and Async ReAct schedule state
`grow-runtime` SHALL project `WatchEvent(type: "tool")` using Solaris v0.12.0's `callId`, inline `rawArguments` (`<= 4 KiB`), `errorCode`, `effectUncertain`, `interactionId`, and `schedule` (`batchRef`, `ack`, `delivered`), hydrating non-oversized large arguments on demand via `tool_facts_by_refs(..., include_arguments: true)` and reading `tool_value` only when a call is terminal or backgrounded. Runtime SHALL map Solaris's 5-state `call.status` contract (`running`, `succeeded`, `failed`, `not-executed`, `backgrounded`) together with `interactionId`, `dispatchStarted`, and `schedule.ack` into `ToolCallLifecycle` (`Queued`, `AwaitingApproval`, `Running`, `Backgrounded`, `Completed`, `Failed`, `Cancelled`), and Pager SHALL reflect queued, awaiting-approval, backgrounded, and cancelled states truthfully across tool rows and turn activity indicators.

#### Scenario: Queued or built-in tool carries inline rawArguments before execution completes
- **WHEN** Solaris emits `WatchEvent(type: "tool")` with `status = "running"`, `dispatchStarted = false`, `schedule = {"batchRef": "req_1", "ack": "queued"}`, `callId = "call_1"`, and inline `rawArguments`
- **THEN** `grow-runtime` projects `ToolCallLifecycle::Queued`, `call_id = "call_1"`, `schedule = Some(...)`, and parsed `raw_input` immediately without invoking `tool_value`, and Pager displays the queued tool's subject and queued state.

#### Scenario: Backgrounded and not-executed calls render truthfully instead of generic failure
- **WHEN** Solaris emits `status = "backgrounded"` followed by `tool_progress` (`summary`/`progress`), or emits `status = "not-executed"` for an unrun call
- **THEN** `grow-runtime` emits `ToolCallLifecycle::Backgrounded` (retaining live progress updates on the same `callRef` row) and `ToolCallLifecycle::Cancelled` respectively, and Pager displays `"Backgrounded"` / `"Cancelled"` rather than generic `"Failed"` or `"Command failed"`.

### Requirement: Cross-conversation actions identify targets by conversation title and refresh live and on replay
All cross-conversation UI surfaces (`Send to conversation`, `Ask conversation`, `Consulted by`, `Cancel conversation`, `Worktree …`, `Waiting on …` for `conversation_observe`, and nested `Delegated from …` headers) SHALL display the target conversation's semantic title as the primary target label (falling back to `<short-role> (<short-id>)` when no title is available yet), rather than prefixing a long `namespace/role` string that truncates the title away. When a child conversation's title updates asynchronously via `SubagentUpdated` (e.g., sideband summarization) or when a historical transcript page is hydrated, Pager SHALL refresh matching cross-conversation tool rows in place with the resolved title.

#### Scenario: Sibling conversations of the same agent role display distinct titles on Send and Ask rows
- **WHEN** the parent invokes `conversation_send` or `conversation_ask` targeting two sibling `software-engineering/software-architect` conversations titled `核对 OpenSpec 规格和实现状态` and `核对 OpenSpec 优先级和实施边界`
- **THEN** the two scrollback rows display `Send to conversation → 核对 OpenSpec 规格和实现状态` and `Send to conversation → 核对 OpenSpec 优先级和实施边界` without losing the title to role-prefix truncation.

#### Scenario: Late-arriving sideband title updates already-rendered cross-conversation rows in place
- **WHEN** `Send to conversation` or `Ask conversation` renders before a child's sideband title completes and `SubagentUpdated` subsequently delivers the child's semantic title
- **THEN** Pager updates the existing scrollback row header in place to display the child's semantic title.

### Requirement: Turn failure notices avoid redundant code duplication and surface readable context
`grow-runtime` and Pager SHALL format `RuntimeEvent::TurnFailed` without repeating `code` when `message` is empty or matches `code` (never rendering `[transport] transport`), mapping well-known Solaris error codes (including `invalid-stream` and `model-error`) to concise readable descriptions and extracting Solaris `v0.13.0`–`v0.16.0` structured error details — including nested `details.transport` (`source`, `status`, `bytes`, `elapsedMs`), `rate-limit` (`status`, `retryAfterMs`), `stream-idle-timeout` (`limit`, `elapsedMs`), `incomplete-stream` (`bytes`, `elapsedMs`), `invalid-stream` (`status`, `code`, or disjoint `v0.16.0` closed-enum `reason`), `model-error` (`upstream.type`, including unified `refusal`), and `context-overflow` token counts — from top-level `details` or `error.details`.

#### Scenario: Solaris transport failure renders readable explanation without duplicating code
- **WHEN** Solaris emits `turn_failed` with `code = "transport"`, `message = "transport"`, and `details = { "transport": { "source": "stream-read-exception", "elapsedMs": 6120, "bytes": 4820 } }`
- **THEN** `grow-runtime` and Pager render `[transport] stream-read-exception, 4820 B, 6.1s` (and fall back to `[transport] Upstream connection interrupted` when no structured details exist), never repeating `transport` verbatim as `[transport] transport`

#### Scenario: Rate-limit and idle-timeout structured details surface cleanly
- **WHEN** Solaris emits `turn_failed` with `code = "rate-limit"` and `details = { "status": 429, "retryAfterMs": 2000 }`, or `code = "stream-idle-timeout"` with `details = { "limit": 60000, "elapsedMs": 60012 }`
- **THEN** the formatted failure message surfaces the structured fields (`HTTP 429, retry after 2s` and `limit 60s, 60.0s`) alongside the error code

#### Scenario: Solaris v0.16.0 invalid-stream reason and model-error refusal surface cleanly
- **WHEN** Solaris `v0.16.0` emits `turn_failed` with `code = "invalid-stream"` and `details = { "reason": "conflicting-tool-identity" }` (or `empty-tool-stop`), or `code = "model-error"` with `details = { "upstream": { "type": "refusal" } }`
- **THEN** `grow-runtime` and Pager render `[invalid-stream] conflicting-tool-identity` (falling back to `[invalid-stream] Upstream returned an invalid model stream` when bare) and `[model-error] refusal`

### Requirement: Header context meter projects Solaris context_budget estimatedInputTokens

`grow-runtime` SHALL parse `session.context_budget(Some("main"))` using Solaris's canonical `estimatedInputTokens`, `contextTokens`, and optional `softTriggerTokens` fields when building `ContextInfo` for session snapshots and `RuntimeEvent::ContextUpdated` events, and SHALL emit `RuntimeEvent::ContextUpdated` when model, agent, or behavior bindings change.

#### Scenario: Non-empty conversation reports live estimated context usage instead of zero

- **WHEN** Solaris `context_budget` returns `estimatedInputTokens = 18420`, `contextTokens = 475000`, and `softTriggerTokens = 344000`
- **THEN** `grow-runtime` populates `ContextInfo { used: 18420, total: 475000, auto_compact_threshold_percent: 72, .. }` so the top-right context meter displays live context usage rather than `0 / 475K`.

#### Scenario: Model or agent switch publishes updated context budget immediately

- **WHEN** a session changes its active model, agent, or behavior binding
- **THEN** `grow-runtime` recomputes `ContextInfo` from Solaris `context_budget` and emits `RuntimeEvent::ContextUpdated` immediately without waiting for the next turn.

### Requirement: Prompt folding honors sticky-header height budgets with disclosure indicators and accurate visual line counts
`UserPromptBlock` SHALL honor `BlockContext.max_lines` so sticky headers never hard-clip body text, disclosure indicators, or bottom padding, and `EntryRenderer::estimate_content_lines` SHALL size unmeasured collapsed `UserPromptBlock` entries to match their rendered collapsed height. Hidden-line counts SHALL reflect exact wrapped visual lines at the current width. Ordinary foldable user prompts SHALL render a dedicated muted disclosure footer (`▸ +N lines` when collapsed, `▾ Collapse` when expanded, excluded from text selection) instead of appending inline `(+N lines)` suffixes onto the end of content lines.

#### Scenario: Sticky-pinned delegated or long user prompt never clips mid-sentence without its disclosure indicator
- **WHEN** a long delegated or ordinary user prompt is scrolled above the viewport and pinned as a sticky header (measured or lazily estimated, or shrunk via `ctx.max_lines`)
- **THEN** `UserPromptBlock::output` fits within `ctx.max_lines`, retains bottom padding when `render_height >= 3`, and keeps its `▸` disclosure indicator and exact `+N lines` count visible.

#### Scenario: Ordinary long user prompt uses dedicated disclosure footer without inline count collision
- **WHEN** an ordinary user prompt wraps beyond 3 visual lines
- **THEN** collapsed mode shows 2 clean body preview lines followed by a non-selectable `▸ +N lines` footer row reporting the exact hidden visual line count, and expanded mode shows all body lines followed by a non-selectable `▾ Collapse` footer row.

### Requirement: Bootstrap model catalog matches runtime ModelInfo schema
Pager SHALL construct its pre-session bootstrap `ModelState` from `RuntimeConfig` using `grow_runtime::types::ModelInfo::from_resolved` so typed `provider_id`, `protocol`, `context_window`, `accepts_images`, and `reasoning_efforts` match session-hydrated catalogs before `SessionCreated`, without synthesizing redundant `"{provider_id} · {protocol}"` text into `ModelInfo.description` (which would repeat the `<provider>/` prefix and leak wire-protocol names in `Pick model` / `/model` lists).

#### Scenario: Pre-session Pick model shows provider descriptions and full metadata
- **WHEN** Pager builds bootstrap `ModelState` from `RuntimeConfig` before any session is created
- **THEN** each `ModelInfo` matches `ModelInfo::from_resolved` with `description: None` (so `Pick model` renders clean `<provider>/<model>` rows without redundant provider/protocol suffixes) while carrying typed `provider_id`, `protocol`, `context_window`, `accepts_images`, and `reasoning_efforts`

### Requirement: Pre-session and mid-turn model switches provide immediate visible feedback
When an `AgentView` has no bound `session_id` yet (`session_id.is_none()`), selecting a model or effort via `Pick model`, `/model`, or `/effort` SHALL record `deferred_model_switch`, display immediate toast feedback (noting project-directory selection when the project picker is open), project the selected model/effort into the pre-session prompt footer, context-window fallback, and `Pick model` / `Pick reasoning effort` current markers, and propagate the selected model into project-picker session creation. When a bound session (`session_id.is_some()`) receives a changed model/effort switch while a turn is running, Pager SHALL preserve committed `session.models.current` until authoritative `RuntimeEvent::ModelChanged` arrives while persistently displaying the pending transition in BOTH Full TUI and Minimal TUI:
- the prompt footer model label SHALL render `<committed> → <target>` (or `<model> (<from> → <to>)` for effort-only switches) until `RuntimeEvent::ModelChanged` settles it to `<target>`;
- the turn-status `control_status` slot (`live_status`) SHALL surface the pending control summary (e.g. `model → <target> (next step)`) whenever no higher-priority live feedback (`recap`/`compaction`/`worktree`/`doctor`) is active;
- an immediate toast SHALL notify that the switch takes effect at the next step (`"Model switching at next step: …"`), and once `RuntimeEvent::ModelChanged` resolves a pending mid-turn switch, Pager SHALL clear the transition marker and show a confirmation toast (`"✓ Model switched: …"`).

#### Scenario: Model selected before session creation updates pre-session display and shows toast
- **WHEN** `Action::SwitchModel` is dispatched for an agent whose `session_id` is `None`
- **THEN** `deferred_model_switch` stores the selection, the pre-session display projection (`models_for_display`) and command pickers reflect the selected model and effort immediately, and a visible toast confirms the queued selection

#### Scenario: Model selected while project picker is open carries into CreateSession
- **WHEN** the user selects a model while `pending_project_create` is active and then confirms a project directory
- **THEN** `Effect::CreateSession` receives the selected `model_id` (and retains any explicit effort in `deferred_model_switch` for post-create application)

#### Scenario: Model switch during an active turn shows queued toast without mutating committed model
- **WHEN** `Action::SwitchModel` or `Action::PatchEffort` requests a different model or effort while a bound session has a turn running
- **THEN** `session.models.current` remains at the committed model until `RuntimeEvent::ModelChanged`, the Full TUI and Minimal TUI prompt footer renders the `<committed> → <target>` transition, `live_status` renders `model → <target> (next step)` in the running turn-status row, and a next-step toast notifies the user

#### Scenario: Mid-turn ModelChanged settles persistent footer transition and confirms switch
- **WHEN** `RuntimeEvent::ModelChanged` arrives while a turn is running and resolves the pending mid-turn sampling control
- **THEN** the prompt footer settles to `<target>`, `live_status` clears the model transition, and a confirmation toast (`"✓ Model switched: …"`) confirms the switch took effect

### Requirement: Child conversation turn completion renders one deduplicated parent-delivery footer
A child conversation phase that completes normally SHALL append at most one `SessionEvent::TurnCompleted` footer per `turn_id`, driven authoritatively by `RuntimeEvent::TurnCompleted` (and replay fallback only when no completion marker is present). Lifecycle transitions (`SubagentUpdated`, spawn-time or post-turn `ConversationPhaseChanged("idle"|"closed")`) SHALL NOT append duplicate markers or fabricate `0.0s` durations, and cancelled/killed children SHALL NOT render `TurnCompleted`. The child completion footer SHALL render with `accent_assistant` visual framing (matching `↳ Delegated from …`) and an explicit parent-delivery provenance label (`↗ Reported to <parent> · Worked for <elapsed>`, or `↗ Reported to <parent>` when duration is unknown), where `<parent>` is `"main"` for direct children and the parent's resolved semantic title for nested children, refreshing in place when a nested parent's title updates asynchronously. Root conversation `Worked for <elapsed>` footers SHALL remain unchanged.

#### Scenario: Child phase completes alongside SubagentUpdated and ConversationPhaseChanged idle
- **WHEN** a child conversation finishes a turn and receives `SubagentUpdated`, `RuntimeEvent::TurnCompleted`, and `RuntimeEvent::ConversationPhaseChanged("idle")` in any order
- **THEN** the child scrollback contains exactly one `SessionEvent::TurnCompleted` footer for that `turn_id` with non-zero honest elapsed time (or omitted elapsed if genuinely unknown), displaying `↗ Reported to main` with an `accent_assistant` rail, and returns child turn state to `Idle` so a subsequent phase starts with a fresh elapsed anchor and its own single footer

#### Scenario: Nested child reports to another child conversation whose title updates later
- **WHEN** a grandchild conversation spawned by a parent child conversation completes a phase and the parent conversation subsequently receives a sideband semantic title via `SubagentUpdated`
- **THEN** the grandchild's completion footer initially names its parent and refreshes in place to `↗ Reported to <parent semantic title>`

### Requirement: Slash `/goal` exposes `set` whenever no unfinished Goal exists
`/goal` argument completion SHALL offer `set` whenever no unfinished Goal exists (`current_goal_objective` is absent), including when the session is already in `BehaviorId::Goal`.

#### Scenario: User switches to Goal behavior and opens `/goal` completion before setting an objective
- **WHEN** `behavior_mode == BehaviorId::Goal` and `current_goal_objective` is `None`
- **THEN** `/goal` completions include `set` alongside `status`

### Requirement: Solaris automatic attempt retries display status and discard uncommitted failed drafts
`grow-runtime` SHALL propagate Solaris `delta` `(requestRef, attempt)` identity on `RuntimeEvent::TextDelta` / `RuntimeEvent::ReasoningDelta` and project Solaris `WatchStream` `attempt_retry` events as `RuntimeEvent::AttemptRetry`. When `attempt_retry` occurs for `purpose == "turn"` on a root or child conversation, Pager SHALL discard any uncommitted streaming thinking or assistant-text preview blocks belonging to `(requestRef, failedAttempt)` without altering prior committed steps or tool rows, set `TurnActivity::Retrying` with attempt progress (`nextAttempt/maxAttempts`), scheduled backoff wait (`delay_ms`), and concise reason in the turn status indicator (and child `activity_label`), and clear the retrying indicator automatically once the next attempt resumes streaming or the turn settles. Headless JSON output SHALL likewise truncate partial text/thought accumulated during a failed attempt when `hadDelta` is true. Non-turn `attempt_retry` events (e.g. `sideband`, `compaction`, `probe`) SHALL NOT discard foreground turn scrollback or overwrite foreground turn activity.

#### Scenario: Mid-stream transport failure retries cleanly without duplicating partial output
- **WHEN** attempt 1 of a turn streams partial thinking and assistant text under `(requestRef = "req_1", attempt = 1)`, Solaris emits `attempt_retry` with `failedAttempt = 1`, `nextAttempt = 2`, `maxAttempts = 10`, `delayMs = 8000`, `hadDelta = true`, `code = "transport"`, and `details.transport.source = "stream-read-exception"`, and attempt 2 subsequently streams fresh output
- **THEN** Pager removes attempt 1's provisional thinking and assistant-text blocks from scrollback while keeping earlier committed blocks and tool rows intact, displays `Retrying (2/10 in 8s · stream-read-exception)…` during backoff (omitting `in …` when `delayMs == 0`), and clears the retry indicator when attempt 2 streams its fresh output without concatenated fragments

#### Scenario: Pre-delta retry updates status without disturbing committed scrollback
- **WHEN** attempt 1 fails before emitting any delta (`hadDelta = false`) and Solaris emits `attempt_retry` with `nextAttempt = 2`, `maxAttempts = 4`, `delayMs = 0`, `code = "rate-limit"`
- **THEN** Pager preserves all existing scrollback entries and updates the active status indicator to `Retrying (2/4 · …)…`

#### Scenario: Non-turn sideband retry does not disrupt foreground turn state
- **WHEN** Solaris emits `attempt_retry` with `purpose = "sideband"` while a root turn is streaming
- **THEN** Pager neither removes foreground streaming blocks nor overrides the foreground turn activity indicator

### Requirement: Direct MCP tool calls render through structured MCP presentation
Pager SHALL 将 Grow v3 直连注册的 `mcp__<server>__<tool>` 工具调用（包含实时事件与历史回放）统一投影为 `ToolCallBlock::UseTool`，归入 `VerbGroupKind::McpCall`，并在折叠行、展开面板、详情弹窗、状态栏、子会话活动与 Dashboard peek 中以可读的 `<Server> · <tool>` 形式展示，而非裸工具名或未截断原始 JSON。

#### Scenario: Direct MCP call collapsed and verb-grouped
- **WHEN** 实时工具事件或历史回放包含 `mcp__atlas__project` 及 JSON 对象参数
- **THEN** Pager 将其投影为 `ToolCallBlock::UseTool`，默认以折叠态展示 `Atlas · project` 与关键参数摘要，并归入 `VerbGroupKind::McpCall`（`Called N MCP tool(s)`）。

#### Scenario: Shallow JSON MCP output expands cleanly and opens full modal
- **WHEN** 用户展开包含浅层 JSON 对象输出（含 `null` 字段）的 `UseToolCallBlock` 或按 `Enter` 打开详情视图
- **THEN** 内联展开面板以 `key: value` 结构化行展示输入参数与非空输出字段（路径按会话目录或 `~` 缩短，长/嵌套输出按行数上限截断并提示 `press Enter to view`）；按 `Enter` 打开的 `BlockViewerPane` 展示完整未截断参数与完整输出/错误。

#### Scenario: Running MCP status avoids bash syntax highlighting
- **WHEN** 主会话或子会话正在执行 `mcp__atlas__project`
- **THEN** `TurnStatus` 与子会话活动标签展示 `Calling Atlas · project`（以及排队/审批/后台态的 `Atlas · project`），不带 `Run ` 前缀或 shell 语法高亮；Dashboard peek 展示 `MCP · Atlas`。

### Requirement: Built-in tool calls follow layered presentation with inspectable parameters
Pager SHALL 按核心工作区工具、子会话通信与系统控制原语、MCP 集成工具分层展示工具调用；实时与历史回放使用一致的工具类别判定，避免 `list_dir`、`lsp`、`write`、`hashline_*` 错配，并为内置系统控制工具与技能加载保留结构化输入参数及 `Enter` 完整详情视图。

#### Scenario: Built-in workspace tools route accurately on live and replay
- **WHEN** 会话实时执行或回放 `list_dir`、`lsp`、`write`/`write_file`、`hashline_read`/`hashline_edit`/`hashline_grep`
- **THEN** `list_dir` 路由到 `ToolCallBlock::ListDir`，`lsp` 展示操作类型、目标文件/符号与结构化参数，`write`/`write_file` 标记为创建文件，`hashline_*` 在回放与实时路径保持相同 `ToolKind`。

#### Scenario: System control primitives and skills expose parameters and detail viewer
- **WHEN** 会话调用 `conversation_send`/`conversation_ask`/`conversation_consulted`、`conversation_cancel`、`worktree_land`、`plan_control`、`create_goal`/`get_goal`、`monitor`、`search_skills`、`recall_context`、`read_artifact`、`list_active_sessions` 或 `load_skill`
- **THEN** 子会话通信保留独立 `CommunicationBody` 卡片与原始/协议数据切换，系统控制原语以 `accent_system` 独立行展示且不混入普通工具折叠组，展开或按 `Enter` 打开 `BlockViewerPane` 时可查看结构化输入参数与完整输出/错误（包括 `ToolCallBlock::Skill`）；`plan_control` 仍保持 Plan 视图点击识别。

### Requirement: Background task detail viewer renders live command and output without scrollback entries
TUI `Tasks` 面板与滚动历史打开后台任务详情（双击、点击查看按钮、`Enter` 或 `Ctrl-F`）SHALL 直接以会话任务状态（`bg_tasks`）为事实源打开并持续显示 `BlockViewerPane`，不得因 v3 后台任务不存在独立 `RenderBlock::BgTask` 滚动条条目而在首帧关闭弹窗。详情弹窗 SHALL 展示任务描述、完整语法高亮 `$ command`、实时运行/完成/失败状态（含耗时与 `exit_code`/`signal`）以及受 `BG_TASK_MAX_STDOUT` 尾截断约束的执行输出，并支持 `Y` 复制完整命令。

#### Scenario: Double-clicking a running task without a scrollback entry
- **WHEN** 用户在 `Tasks` 面板双击、点击查看按钮或按 `Enter`/`Ctrl-F` 打开一个 `scrollback_entry_id` 为 `None` 的后台任务
- **THEN** 详情弹窗保持打开并渲染任务描述、完整 `$ command`、运行状态及从 `output_file` 读取的最新输出；若尚无输出则显示清晰的空状态提示，而非空白或首帧自动关闭。

#### Scenario: Live output streaming and terminal failure status
- **WHEN** 后台任务在详情弹窗打开期间持续向 `output_file` 追加日志，随后以非零退出码或信号结束
- **THEN** 弹窗在运行期间按文件变更增量刷新输出（超过 `BG_TASK_MAX_STDOUT` 时保留尾部），任务结束时同步最终输出并将状态切换为失败/已终止并展示对应的 `exit_code` 或 `signal`。

#### Scenario: Copying command from a scrollback-less task viewer
- **WHEN** 用户在由 `Tasks` 面板打开且无滚动条条目的后台任务详情弹窗中按下 `Y`
- **THEN** 完整任务命令通过 `RenderBlock::BgTask` 元数据复制到剪贴板。

### Requirement: Failed tool calls are expandable to inspect the error reason
Every failed or cancelled tool call block rendered in the scrollback (`Read`, `Edit`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `Execute`, `UseTool`, `Other`, `Skill`) SHALL report `is_foldable() == true` when an error is recorded so the row displays a foldable indicator and double-clicking expands inline to display the wrapped error reason in error styling. Opening the detail viewer (`Enter`) on an error-only tool call block SHALL also render the error message rather than silently failing to open or displaying blank content. `grow-runtime` and `pager` SHALL preserve concrete tool failure reasons (extracting `/error/details/message` and unwrapping Solaris JSON error receipts `{"error":{"code":...,"message":...}}`) instead of discarding them for generic fallback labels.

#### Scenario: Double-clicking a failed Read or Search or ListDir or WebFetch tool call expands to show the failure reason
- **WHEN** a tool call (`read_file`, `list_dir`, `grep_search`, `web_fetch`, `search_tools`, `search_replace`, or `bash` with empty output) fails with a concrete error message (including a Solaris JSON error receipt)
- **THEN** the scrollback block carries the unwrapped failure reason, reports `is_foldable() == true`, renders wrapped error text when expanded via double-click or fold toggle, and displays the error in `BlockViewerPane` when opened

### Requirement: Workflow subsystem is removed from Grow v3
Grow v3 SHALL NOT expose Rhai Workflow definitions, execution engines, tools, `BehaviorId::Workflow`, `/workflow` slash commands, workflow overlays, or workflow scrollback/task projections.

#### Scenario: No workflow behavior, runtime tool, slash command, or UI surface exists
- **WHEN** Grow starts via CLI or TUI
- **THEN** `BehaviorId::Workflow`, the `workflow` runtime tool, `/workflow`, `/workflows`, `/workflow-run`, bundled `deep-research.rhai`, and workflow overlays/blocks are absent, and the supported Behaviors are `Normal`, `Orchestrator`, `Plan`, and `Goal`.

### Requirement: Pager synchronizes Solaris v3 tools, behaviors, and skill slash commands from RuntimeController
Pager SHALL synchronize active session tool capabilities, supported Behaviors (`Normal`, `Orchestrator`, `Plan`, `Goal`), and enabled user-invocable Skills directly from `RuntimeController` into session state and slash completion catalogs whenever a session opens, loads, resyncs, or reloads skills.

#### Scenario: Scheduler-gated and behavior-gated commands unlock on Solaris v3 session open
- **WHEN** a Grow v3 session opens or loads with `scheduler_create` active and Solaris v3 behaviors enabled
- **THEN** `session.available_tools` contains the active tool set so `/loop` is visible and executable, and `behavior_availability` advertises `Normal`, `Orchestrator`, `Plan`, and `Goal` so `/behavior goal` and `/goal` succeed.

#### Scenario: User-invocable skills appear in slash completion
- **WHEN** `Effect::RefreshAvailableCommands` runs or `RuntimeEvent::SkillsUpdated` arrives for a session with enabled user-invocable skills
- **THEN** those skills are projected into `session.available_commands` with `skill` provenance metadata so users can complete and invoke `/<skill>` from the prompt.

### Requirement: Host goal slash commands dispatch directly to RuntimeController without silent fallthrough
`Effect::ExecuteSlashCommand` SHALL strip leading `/` prefixes, route `/goal` runtime management commands to `RuntimeController`, emit a command receipt on success, and return an explicit method-not-found error for unrecognized host commands rather than silently succeeding.

#### Scenario: Goal host commands execute against the addressed session
- **WHEN** a user invokes `/goal set <objective>` or `/goal pause`
- **THEN** `Effect::ExecuteSlashCommand` routes the command to the targeted `session_id` on `RuntimeController` and projects the resulting state change or explicit rejection notice.

#### Scenario: Unrecognized host slash command fails explicitly
- **WHEN** `Effect::ExecuteSlashCommand` receives an unsupported command name
- **THEN** it returns an explicit `MethodNotFound` error rather than silently returning success.

### Requirement: Context compaction completion renders chronologically without turn-end deferral
When `RuntimeEvent::CompactionSettled` arrives with `compacted == true`, Pager SHALL route both `SessionEvent::CompactionCompleted` and zero-token compaction lifecycle notices through `StreamUpdateTracker::record_compaction_block` rather than buffering a single `PendingCompaction` slot until `finish_turn()`. When no uncommitted active streaming preview entry exists, the compaction block SHALL append immediately at the scrollback tail; when background compaction settles concurrently with active streaming, it SHALL insert immediately before the earliest uncommitted active streaming preview entry (`insert_block_before`) so `current_agent_msg` stays at `is_last == true` in `pager-minimal` (preventing premature print-once commits, dropped trailing deltas, or permanently printed retry-discarded drafts). Multiple compactions within one long-running turn SHALL each remain visible in scrollback in order, and a later unrelated `TurnFailed` SHALL appear after subsequent post-compaction activity rather than directly beneath a deferred compaction event.

#### Scenario: Multi-compaction turn preserves every compaction in order ahead of later failure
- **WHEN** a single turn completes two context compactions (`400k -> 20k`, then `492.5k -> 15.4k`) followed by additional assistant/tool output and a later unrelated `TurnFailed`
- **THEN** scrollback renders both `CompactionCompleted` blocks at the points where each compaction settled, followed by the post-compaction assistant/tool blocks and finally the `TurnFailed` block, without dropping the first compaction or teleporting the second compaction directly above `TurnFailed`.

#### Scenario: Background compaction settling mid-stream preserves active streaming tail and retry discard
- **WHEN** background compaction emits `CompactionSettled { compacted: true, before_tokens: Some(400_000), after_tokens: Some(20_000) }` while an assistant response is actively streaming (`current_agent_msg` uncommitted, optionally preceded by a committed or uncommitted `current_thinking` block)
- **THEN** `record_compaction_block` inserts `CompactionCompleted` before the earliest uncommitted streaming preview entry so `current_agent_msg` remains the final uncommitted entry, subsequent `TextDelta` chunks continue appending into it, and a subsequent mid-stream `AttemptRetry` still discards the provisional draft cleanly.

### Requirement: CLI session resume resolution enforces directory scoping across TUI and headless
CLI startup session resolution (`--resume`/`-r`, `--continue`/`-c`, `--session-id`/`-s`, `--fork-session`, `--worktree`/`-w`, and `--cwd`) SHALL share one canonical flag-intent and materialization pipeline across interactive TUI and headless (`-p`) modes, honoring pre-sandbox pinning (`resume_title_pinned`) so post-sandbox materialization does not re-run title selection. Explicit session IDs SHALL resolve across directories and open in the session's persisted working directory (`meta.cwd`) without relocating the session to the caller's `--cwd`. Non-ID title lookups (`--resume <title>`), bare `--resume`, and `-c`/`--continue` SHALL scope strictly to the canonicalized effective launch directory and SHALL fail closed without falling back to sessions from other directories or worktrees. Non-ID title lookups SHALL use trimmed case-insensitive matching with sole-manual-rename tie-breaking, fail closed on remaining ambiguity with candidate IDs, never match UUID-shaped arguments against titles, and report `title_miss_hint` when unmatched (including with `--worktree`). `PagerArgs::apply_cwd` SHALL normalize `args.cwd` to its canonical path after changing the working directory so relative `--cwd` paths do not double-resolve downstream.

#### Scenario: Headless title resume misses when title exists only in another worktree
- **WHEN** session A with title `"worker-a"` exists in worktree A, no session with that title exists in worktree B, and headless mode is invoked in worktree B (or with `--cwd` pointing to B) with `--resume "worker-a"`
- **THEN** resolution fails closed before opening any session or issuing any model request, emits a structured error when using JSON/streaming output formats, and leaves session A untouched.

#### Scenario: Headless bare resume and continue stay within the current worktree
- **WHEN** sessions exist in worktree A, worktree B has no sessions, and headless mode is invoked in worktree B with bare `--resume` or `-c`/`--continue`
- **THEN** resolution fails closed with a current-directory no-session error and does not resume session A or issue any model request.

#### Scenario: Explicit session ID resumes cross-directory in its persisted working directory
- **WHEN** headless or TUI mode is invoked in worktree B (with or without `--cwd B`) with `--resume <session-id-of-A>`
- **THEN** resolution locates session A by exact ID, opens it in A's persisted `meta.cwd` (never relocating A to B), and emits A's actual `cwd` in headless `system/init` metadata.

#### Scenario: Title matching honors current-directory isolation, manual-rename tie-break, ambiguity, and UUID guard
- **WHEN** a session with title `"Shared Task"` exists in both worktree A and worktree B, or two sessions in worktree B share a title, or a non-existent UUID matches a session's title
- **THEN** invoking `--resume "shared task"` in B selects B's session (not A's), a sole manually renamed session in B wins over auto-titled duplicates while remaining duplicates fail closed listing candidate IDs, and a UUID-shaped argument never matches by title.

#### Scenario: Invalid startup flag combinations and missing worktree resume targets fail closed in headless
- **WHEN** headless mode receives `-s` with `-r`/`-c` without `--fork-session`, `--fork-session` without `-r`/`-c`, `--fork-session` combined with `--worktree`, a non-UUID or already-used `-s`, or `--worktree --resume <missing>`
- **THEN** startup fails closed before starting a runtime controller or creating a worktree, emitting the error through the active headless output format.

#### Scenario: Relative `--cwd` is normalized after changing working directory
- **WHEN** Grow is invoked with a relative `--cwd` path (such as `--cwd ./worktree-b`)
- **THEN** `PagerArgs::apply_cwd` canonicalizes `args.cwd` after switching into it so subsequent config, sandbox, title lookup, and headless session execution all resolve against the same canonical directory.

### Requirement: Dispatched edits leave the approval waiting state
Grow SHALL 根据派发进度显示普通工具的审批状态。Solaris 在调用记录上保留审批 ID 时，已经开始派发的调用 SHALL 显示为运行中。

实现入口见 `crates/grow-runtime/src/controller.rs` 的 `classify_tool_call_lifecycle`。

#### Scenario: 批准受保护的编辑
- **WHEN** 携带审批 ID 的编辑从等待授权转为已派发，即使调度记录仍带有早先的 queued 标记
- **THEN** 客户端将同一编辑的活动状态切换为运行中。

#### Scenario: 原生问答在派发后等待答复
- **WHEN** 内置 ask_user 在派发后打开交互并等待答复
- **THEN** 客户端继续显示等待交互。

### Requirement: Grow filters and coalesces the live Solaris session watch

Grow SHALL subscribe to live events across the root and child conversations with Solaris delta coalescing enabled and SDK default queue bounds. Its subscription SHALL retain text and reasoning deltas, turn lifecycle, conversation state and binding, tool state and progress, interaction settlement, task board, usage, attempt retry, compaction and tool catalog updates. It SHALL exclude unconsumed SDK snapshot, activity and skills_changed frames. Separate pending interaction delivery and Grow session snapshots SHALL remain available.

#### Scenario: Interleaved conversation output precedes a retry or terminal event
- **WHEN** unread text or reasoning fragments accumulate for multiple conversations during streaming
- **THEN** each stream retains all its text in order, including across multi-byte characters, and a retry, usage update or turn completion for the same conversation cannot overtake its preceding text.

#### Scenario: Recover a bounded subscription
- **WHEN** the SDK terminates a subscriber with slow-observer
- **THEN** Grow opens a new subscription with the same filtering and coalescing and publishes its own fresh session snapshot to reconcile missed lifecycle updates.

### Requirement: Visible code fence labels occupy their own line
Pager 的 Markdown 渲染器 SHALL 将可见的围栏语言标签按原始起始围栏行的标签字节区间显示在其自己的行，正文行范围仅包含代码；当闭合的 `mermaid` 围栏成功渲染为内联图形时，渲染器 SHALL 隐藏起始 `mermaid` 标签行，不在图形上方残留多余标签文本。

#### Scenario: 带语言标签的单行命令
- **WHEN** 在实时输出或回放中渲染带 `bash` 标签或含转义/HTML 实体 info 标签（如 `c&#43;&#43;`）的代码块
- **THEN** 原始标签与代码正文分别占独立行，正文行范围和代码内容均不包含标签。

#### Scenario: 隐藏或省略语言标签及内联 Mermaid 图形
- **WHEN** 当前样式隐藏语言标签、围栏没有标签，或闭合的 `mermaid` 围栏已渲染为内联图形
- **THEN** 正文或内联图形之前不产生额外的标签行；尚未闭合或回退为源码显示的 `mermaid` 代码块仍按普通代码块保留可见标签行。

### Requirement: Local `/trajectory` viewer enforces capability token, Host validation, XSS escaping, and bounded reads
The local `/trajectory` HTTP server SHALL generate an unguessable per-launch capability token in its URL path, reject requests with non-loopback `Host` headers, send a restrictive `Content-Security-Policy`, HTML-escape all record metadata rendered in the DOM, serve `HEAD` requests via file metadata without parsing `journal.jsonl`, and bound per-request journal reads. Silent auto-update archive downloads SHALL enforce `RELEASE_ARCHIVE_MAX_BYTES`.

#### Scenario: Unauthenticated root request or foreign Host header is rejected
- **WHEN** a browser page probes `/api/records` without the launch capability token or sends `Host: attacker.rebind.invalid`
- **THEN** the `/trajectory` server rejects the request without reading or returning `journal.jsonl` records.

#### Scenario: Malicious HTML in record kind or conversation ID is escaped
- **WHEN** a journal record contains `<img src=x onerror=alert(1)>` in `kind`, `type`, or `conversationId`
- **THEN** the trajectory viewer escapes all HTML entities and renders the literal text without executing script.

### Requirement: Goal availability, minimal-mode Goal projection, and session lifecycle hygiene
Grow SHALL enable `BehaviorId::Goal` and `/goal` before a runtime `BehaviorAvailability` projection arrives (including on welcome tabs, unbound `/new` views, and `/dashboard`) whenever `GROW_GOAL` is enabled (default `true`), and defer to the session's authoritative `BehaviorAvailability` once projected. Minimal mode SHALL display the session's persisted `GoalState` status and objective summary in its prompt info bar even when the active Behavior switches away from `Goal`. Rebinding an agent view to a different session ID or unbinding it SHALL clear stale `goal_state`, `behavior_availability`, Goal overlays, and `TodoPane` items. Rewinding conversation history SHALL clamp any `GoalState` usage baseline that exceeds the rewound session's cumulative token totals so subsequent Goal token accounting remains monotonic and accurate.

#### Scenario: Welcome screen and Dashboard allow Goal selection before session binding
- **WHEN** `GROW_GOAL` is unset or `true` and the user invokes `/behavior goal`, `/goal`, or cycles Behaviors on an unbound `AgentView` or `/dashboard`
- **THEN** `BehaviorId::Goal` is treated as supported without requiring a legacy `"goal"` entry in `available_commands`, whereas `GROW_GOAL=0` disables pre-session `Goal` selection.

#### Scenario: Minimal mode displays Goal status across Behaviors
- **WHEN** a session holds an active, paused, blocked, or budget-limited `GoalState` and the active Behavior is `Goal`, `Normal`, or `Orchestrator`
- **THEN** `pager-minimal`'s prompt info bar renders the Goal status (and objective summary) alongside the active Behavior while keeping `"goal"` visible.

#### Scenario: Rebinding or unbinding clears prior session Goal and TaskBoard state
- **WHEN** an `AgentView` with an active `GoalState`, `BehaviorAvailability`, Goal detail/interrupt state, and `TodoPane` entries binds to a new session ID or unbinds
- **THEN** those prior-session fields reset immediately before any new session snapshot arrives.

#### Scenario: Conversation rewind clamps Goal token baseline
- **WHEN** a session sets a `Goal` after accumulating conversation tokens and then rewinds conversation history to an earlier checkpoint with lower cumulative tokens
- **THEN** the persisted `GoalState` clamps its `baseline_usage` and `baseline_tokens` down to the rewound cumulative usage and updates `tokens_used` without negative wraparound or suppressed post-rewind token counting.

### Requirement: Discovery results reflect the conversation receipt
Grow SHALL project live and replayed Solaris search_tools and search_skills receipts with consistent counts. The client SHALL separate returned tools from admitted tools, show explicit names selection and scoped queries, preserve the Skill system action, and distinguish pending, missing or malformed, empty and failed results.

#### Scenario: Native search returns a page
- **WHEN** a scoped search returns tools or skills with a totalMatched larger than the page
- **THEN** the client shows the returned count and total, retains the page details and identifies tool admissions independently of matches.

#### Scenario: Batch tool selection
- **WHEN** search_tools selects canonical names and Solaris admits them
- **THEN** the client labels the selection, shows requested names and actual admissions and replays the same information from history.

#### Scenario: Empty or unavailable results
- **WHEN** an in-flight search, an unparseable or absent receipt, a failed call and a successful empty page are rendered
- **THEN** only an explicit successful empty result is labelled zero and the failure remains inspectable.

#### Scenario: Selection remains distinct from searching during activity and replay
- **WHEN** a parent or child conversation issues `search_tools` with a names array
- **THEN** the running activity and Dashboard identify activation. The live and replayed activity group counts one activation request for the entire batch separately from searches, without splitting the group.

### Requirement: Cancellation reconciles the editable prompt with the active conversation
Grow SHALL restore an eligible pristine prompt only after its cancellation and rewind are confirmed. Once text, reasoning or a tool has been emitted, cancellation SHALL keep the conversation visible. A stale terminal SHALL NOT end a replacement turn.

#### Scenario: Interrupt before the first output
- **WHEN** the user cancels an uncommitted current prompt before output with an empty composer and no queued drafts
- **THEN** a successful rewind restores it for editing, omits it from resumed history and sends exactly one copy on resubmission.

#### Scenario: Partial answer or newer input
- **WHEN** output has started, a newer draft exists or the original block has committed to native scrollback
- **THEN** cancellation retains the prompt and preceding answers and preserves the newer draft.

#### Scenario: Late cancellation or failed rewind
- **WHEN** a cancelled turn reports again after rewind, or the runtime rejects an outdated rewind
- **THEN** a late event cannot finalize the new turn and a rejected rewind never claims successful removal.

### Requirement: Discovery guidance uses the effective MCP directory
Grow SHALL guide model requests to use the published group identifier and avoid repetitive lookups when a server is missing.

#### Scenario: Server missing from the current catalog
- **WHEN** the requested server is absent from the effective catalog and a scoped lookup finds no tools
- **THEN** guidance asks the model to report the unavailable group and avoid repeating per-name queries against an unchanged catalog.

#### Scenario: Check several names on a large server
- **WHEN** a user wants to check several tool names from one catalog group
- **THEN** guidance asks the model to query the names together, compare the returned identities, and narrow a truncated page only for unresolved names. A presence check needs no separate selection.

### Requirement: Project selection remains usable during background MCP startup
Pager SHALL let the user resolve or skip a pending project choice while MCP connections change. Each placeholder SHALL start at most one session and preserve its initial input.

#### Scenario: Select the current directory during a partial handshake
- **WHEN** the project picker is open, one server is ready and another is still connecting, and the user confirms the current directory or presses Escape
- **THEN** the selected session starts immediately, the composer retains the draft, and the first submitted prompt reaches that session once.

#### Scenario: A command starts the session before project selection
- **WHEN** a command requires the deferred session during MCP initialization and MCP finishes before session creation returns
- **THEN** the command starts the session in the current directory, dismisses the picker and preserves its draft. Later actions and progress updates cannot launch a duplicate session.

### Requirement: First input stays with its intended session
Pager SHALL keep user input attached to the target session across project selection, session binding and asynchronous startup.

#### Scenario: Type directly on Welcome outside a project
- **WHEN** the user starts typing or pasting a draft on Welcome in a directory requiring project selection
- **THEN** the composer accepts the complete draft, including numbers and editing keys. Submitting a normal prompt asks for a directory and confirmation queues the full prompt exactly once. Explicit New Session still prompts immediately.

#### Scenario: A fork or worktree is starting
- **WHEN** the user requests an extension view or a mode change during a fork or worktree launch
- **THEN** Pager retains the request for the original operation and cannot issue a second plain session creation.

#### Scenario: The selected session already has a directory
- **WHEN** a user submits a message to a bound session after a dashboard directory change or supplies an initial or subsequent prompt to a CLI fork from a non-project directory
- **THEN** the message takes the selected session's normal delivery path without reopening the directory picker or dropping the input.

#### Scenario: A Welcome draft outlives the need for a picker
- **WHEN** the user begins editing on Welcome and chooses a project through the dashboard before submitting the draft
- **THEN** submitting creates one session in the chosen directory and queues the draft for delivery.

### Requirement: Thinking previews end when a refolded thought finishes

Pager SHALL 在思考结束时将用户已收回的短预览转成完成态的折叠显示。用户保持展开的正文 SHALL 继续展开。

#### Scenario: 收起思考后同组开始下一段
- **WHEN** 在折叠的活动组中展开正在输出的思考，再收回到短预览，随后该思考结束并开始下一段思考
- **THEN** 保留组摘要与新思考的预览，旧思考不占预览行，展开组仍可查看其耗时和正文。

#### Scenario: 保持单项展开
- **WHEN** 用户展开运行中的思考并保持展开直至完成
- **THEN** 完成后仍能看到该项完整正文。

### Requirement: Activity interactions follow visible rows

Pager SHALL 让活动组的导航、折叠和连击与当前可见的摘要及成员一致。

#### Scenario: 组首思考被设置隐藏
- **WHEN** 已展开的活动组以隐藏的思考为首项，所选位置只有摘要
- **THEN** 快捷键提示和 Enter 操作指向组摘要，不打开隐藏的思考正文。

#### Scenario: 运行中的思考已处于短预览
- **WHEN** 用户在已展开的组内收起思考正文，再在短预览上按左键
- **THEN** 先收回成员正文，再收起所在组，活动预览保持可见。

#### Scenario: 跳到折叠组或原选中行被隐藏
- **WHEN** 用户跳到以折叠组结束的记录末尾、手动收回组内正文或隐藏选中的思考
- **THEN** 选中位置落在可见的可选行，没有可选行时清除选择。

#### Scenario: 快速分别点击摘要与首成员
- **WHEN** 同一条目下的摘要与首成员各被单击一次
- **THEN** 两次单击不触发双击，双击同一目标仍操作该目标。

### Requirement: Thinking layout preserves visible content across clipping and resize

Pager SHALL 保持思考正文的可读性及其与相邻记录的间距。

#### Scenario: 顶部裁剪了思考标题
- **WHEN** 选中条目的标题滚出视口，仅正文仍然可见
- **THEN** 折叠箭头不覆盖正文。若只裁掉组摘要，仍能在可见的成员标题上显示箭头。

#### Scenario: 隐藏组尾思考
- **WHEN** 活动组末尾的思考被隐藏，后面是回答
- **THEN** 摘要或最后一个可见成员与回答之间保留一行间距。

#### Scenario: 阅读思考正文时改变终端宽度
- **WHEN** 非跟随模式下视口顶部位于单独思考或组首思考的正文，终端宽度发生变化且下方内容充足
- **THEN** 正文仍按原逻辑行定位，组摘要和预估高度不使其跳到相邻行或下一条记录。

### Requirement: Live tool failures retain the host explanation

Grow SHALL 在实时失败事件中保留同一调用的工具错误说明，即使 SDK 只返回通用错误码。

#### Scenario: 本地工具执行失败
- **WHEN** 主会话或子会话工具返回具体失败说明，Solaris 实时事件只保留通用执行错误码
- **THEN** Pager 的工具块显示这次调用的说明，状态仍为失败，不以其他调用的输出填补。

#### Scenario: 失败后再打开子会话
- **WHEN** 打开活跃会话的历史页或完整记录，同一调用的错误说明仍在宿主的调用缓存中
- **THEN** 该调用的通用错误说明补为对应的具体原因，保留回执错误码，缓存缺失时原样读取持久回执。不同步骤复用模型的 callId 时，按 Solaris 的 callRef 区分回执。

#### Scenario: 调用取消或缺少具体说明
- **WHEN** 运行时裁定调用取消或超时，或宿主没有对应错误说明
- **THEN** 保留运行时给出的终态与错误信息。

### Requirement: Inline ANSI segmentation and terminal output emulator preserve grapheme cell boundaries

Inline ANSI line segmentation (`ratatui-inline`) and virtual terminal command output rendering (`pager-render` `TermSink`) SHALL measure display column widths and advance or wrap cursor positions strictly by extended Unicode grapheme clusters rather than individual Unicode scalar values. Inline ANSI segmentation SHALL NOT split a multi-scalar grapheme cluster (including variation-selector emoji, ZWJ sequences, regional indicator flags, skin-tone modifiers, and combining mark sequences, even when zero-width SGR escapes appear adjacent to or within the cluster) across wrapped line segments, and SHALL carry active SGR styling cleanly across wrapped segments. The virtual terminal output grid SHALL advance the cursor by 2 columns for double-width graphemes, merge trailing grapheme continuation code points (including `U+FE0F` widening a base symbol from 1 column to 2 columns) into the preceding base cell when no cursor movement intervened, and blank the orphaned partner cell whenever a cursor overwrite or `CSI K` erase splits an existing double-width cell.

#### Scenario: Inline ANSI wrapping preserves variation-selector and ZWJ emoji boundaries
- **WHEN** `split_into_line_segments` wraps an ANSI-styled line containing CJK text, `⚠️` (`U+26A0 U+FE0F`), ZWJ emoji (`👨‍👩‍👧‍👦`), and combining marks at a narrow column width
- **THEN** each emitted segment's visible display width never exceeds the target width (except a single grapheme wider than a 1-column viewport, which stays intact), no grapheme cluster is split across segments, and SGR styling is preserved across segment breaks.

#### Scenario: Combining cluster spanning an inline SGR escape stays together
- **WHEN** `split_into_line_segments` processes a base character and its combining mark separated by an inline SGR sequence right at a wrap boundary
- **THEN** the combined grapheme cluster wraps together as one unit without leaving an orphaned combining mark at the start of the next line, while keeping the inline SGR escape bytes intact.

#### Scenario: Terminal output carriage-return and cursor movement align across wide CJK and emoji output
- **WHEN** simulated terminal output writes double-width CJK characters or emoji followed by `\r`, `\x08`, `CSI D`, or `CSI K` to overwrite or erase a prefix of the line
- **THEN** `TermSink` tracks the 2-column width of each wide grapheme accurately, aligns overwrites to exact terminal display columns, and replaces any half-overwritten wide grapheme partner column with a space instead of shifting trailing text or leaving ghost characters.

#### Scenario: Terminal output merges multi-scalar grapheme continuations and VS16 width upgrades
- **WHEN** simulated terminal output emits a base character followed immediately by combining marks, `U+FE0F` variation selector, or ZWJ sequence code points without intervening cursor movement
- **THEN** `TermSink` merges the continuation code points into the base grapheme cell and upgrades cursor advancement to 2 columns when `U+FE0F` or ZWJ forms a double-width emoji cluster.

### Requirement: Clean turn completion schedules next-prompt suggestion once

Pager SHALL 在每个干净完成的前台轮次后仅调度一次下一提示建议获取：建议功能启用、输入框为空、本地与服务端均无排队提示且会话空闲时，由胜出的终态通道（持久化 `TurnCompleted` 或 `PromptResponse`）触发 `FetchPromptSuggestion`。取消、失败、bash 轮次、仍忙碌或已有待执行排队提示的完成 SHALL NOT 调度获取。

#### Scenario: 持久化终态通道先胜

- **WHEN** 持久化 `TurnCompleted` 通知先于提示 RPC 响应完成一个干净轮次，且会话保持空闲、输入框为空且无排队工作
- **THEN** Pager 为该代理调度一次 `FetchPromptSuggestion` 效果；随后到达的 `PromptResponse` 只合并元数据，不再重复调度。

#### Scenario: RPC 终态通道先胜

- **WHEN** 提示 RPC 响应先于持久化通知完成一个干净轮次，且会话保持空闲、输入框为空且无排队工作
- **THEN** Pager 为该代理调度一次 `FetchPromptSuggestion` 效果；随后到达的持久化通知被忽略，不再重复调度。

#### Scenario: 不满足条件的完成

- **WHEN** 轮次以取消或失败结束、为 bash 轮次、输入框已有草稿，或排队工作已启动下一轮
- **THEN** Pager 不调度下一提示建议获取。

### Requirement: Mid-turn local bash commands queue until foreground completion

While a foreground model turn is active, submitting a `!` shell command SHALL enqueue it as a local bash-mode FIFO entry and SHALL NOT execute it immediately, synthesize a server queue echo, send command text to the model, or finalize the running turn. When the foreground turn reaches its terminal and no earlier queued entry remains, Pager SHALL drain the bash entry through the local runtime with user-bash presentation (`Run (user)` chrome and full output) exactly once. An idle submission SHALL drain immediately.

#### Scenario: Mid-turn bash waits locally

- **WHEN** 用户在模型轮次运行中提交 `! <command>`
- **THEN** the command appears as a local bash queue row, does not run, does not enter the shared server queue, and the running turn continues to completion.

#### Scenario: Terminal promotion executes and renders user bash

- **WHEN** 当前前景轮次结束且队首是排队的 bash 行
- **THEN** Pager 通过本地运行时执行该命令，以 `Run (user)` 样式展开并显示完整输出，模型不会收到命令文本，且该轮次只执行一次。

#### Scenario: Idle bash drains immediately

- **WHEN** 会话空闲且无其他排队项时用户提交 `! <command>`
- **THEN** 本地队列立即排出并执行该命令，不发起模型请求。

### Requirement: Minimal parked plan commits the full plan before a decision

In Minimal mode, while a Plan approval is parked, Pager SHALL commit the complete plan body into native scrollback as its own block anchored above the pending `plan_control` tool row, using the tool call ref carried by the interaction to locate that anchor. The plan or revision SHALL print exactly once and SHALL remain readable in the terminal after quitting without a decision. Interaction settlement SHALL correlate by the Solaris interaction ID, separate from the tool call ref used for anchoring.

#### Scenario: Parked plan is committed before approval

- **WHEN** Minimal displays a parked Plan approval for `plan_control(submit)` or `amend`
- **THEN** the complete plan body appears once in native scrollback above the decision controls before the user answers.

#### Scenario: Quit while parked preserves the plan

- **WHEN** the user quits Minimal without answering a parked Plan approval
- **THEN** the complete plan remains in the terminal's native scrollback.

#### Scenario: Revision prints as its own block

- **WHEN** a revised plan is submitted with a new tool call ref
- **THEN** the revision commits once as its own block without reprinting the prior plan.

#### Scenario: Interaction settlement matches the interaction ID

- **WHEN** the runtime settles the plan approval interaction while the view is open
- **THEN** Pager closes the approval view by matching the interaction ID, not the tool call ref.

### Requirement: Full TUI Plan approval uses authoritative preview and decision receipts

When `RuntimeEvent::InteractionRequested(PlanApproval)` arrives, Pager SHALL open the canonical Plan preview in the full TUI and route approval/review shortcuts through that view. The interaction prompt SHALL carry the runtime's authoritative `submission_id`, `artifact_revision` and `artifact_hash`, and Pager SHALL preserve those identities instead of deriving a new submission from its local preview counter.

Runtime Plan approval resolution SHALL preserve the typed outcome (`Approved`/`Cancelled`/`Abandoned`/`Deferred`), feedback, submission identity and decision identity. After durable interaction settlement runtime SHALL publish `RuntimeEvent::PlanDecisionAccepted` with the accepted receipt; Pager SHALL verify session/binding, submission, decision, action and feedback before clearing the confirmation view and submission comments. Status-query results SHALL report `accepted` with the matching receipt or `unconfirmed`, and SHALL NOT leave a later confirmation permanently blocked by an early query or stale `approved`/`rejected` shape.

#### Scenario: Full TUI approval opens the Plan preview

- **WHEN** a live `plan_control(submit)` interaction reaches the full TUI with plan content
- **THEN** Pager opens `plan.md` in the line viewer with `s request changes`, `q abandon` and the complete plan body visible before any user decision.

#### Scenario: Accepted decision releases confirmation and admits the next revision

- **WHEN** the user submits approve, revise, abandon or defer and the runtime durably resolves the interaction
- **THEN** the matching accepted receipt clears the pending confirmation and comments, and a subsequent Plan submission opens normally without being blocked by the previous decision.

#### Scenario: Defer ends the live turn without resampling implementation

- **WHEN** the user chooses defer on a live Plan approval
- **THEN** Pager shows the accepted confirmation, the Plan candidate remains retained and unapproved, the live turn ends with normal completion presentation without issuing an implementation model request, and the deferred decision is durable in the session journal.

#### Scenario: Retained Plan survives restart and reopens the same submission

- **WHEN** a deferred Plan session is suspended and resumed in a new process, or a live approval is suspended before any decision
- **THEN** the runtime reconstructs the retained Plan and re-emits a live approval for an undecided waiter; `/plan view` resolves the retained artifact and `r review` opens approval bound to the exact same submission/revision/hash. Approving the retained review transitions to Normal and starts exactly one implementation turn.

#### Scenario: Completion projects complete Plan status

- **WHEN** an approved Plan's `plan_control(complete)` tool call succeeds
- **THEN** Pager projects `[Plan: Complete]` and retains the completion report for Plan details without replaying the plan submission.

### Requirement: Three-mode deterministic recall_context system action presentation

Pager SHALL project Solaris `v2.0.1` `recall_context` tool calls across live `WatchStream` updates and historical transcript replay as distinct system-action rows tailored to all three deterministic modes:
- **Search mode** (`query`): header displays `Recall context: <query>`, spinner activity indicates searching compacted context, and terminal summary displays matched count (`<returned> of <total> results` / `<N> results`, or `No compacted history` when `status == "no_compacted_history"`).
- **Range mode** (`startUnitId`, optional `endUnitId`): header displays `Recall context · <startUnitId>` or `Recall context · <startUnitId>..<endUnitId>`, spinner activity indicates reading compacted units, and terminal summary displays unit pagination progress (`<returned> of <total> units` when `remainingUnits > 0`, otherwise `1 unit` / `<returned> units`).
- **MessageSlice mode** (`messageIndex`, optional `callId`, optional `offset`): header displays `Recall context · msg #<messageIndex>` (appending `(<callId>)` when slicing tool-call arguments), pending status reflects non-zero byte offsets (`Recalling from <offset>`), terminal summary displays byte-slice progress (`<start>–<next> / <total>`, `<total> · done`, or `Oversized arguments`), and expanded block output displays the unescaped `text` slice directly.
Cancelled and failed calls SHALL render `Cancelled` and `Failed` respectively.

#### Scenario: Search, Range, and MessageSlice recall_context calls render mode-specific headers and pagination summaries

- **WHEN** a session executes `recall_context` in Search mode (`{"query": "auth token"}`), Range mode (`{"startUnitId": "u_2", "endUnitId": "u_6"}`), and MessageSlice mode (`{"messageIndex": 14, "offset": 2048}`)
- **THEN** Pager renders each call as a `system_action` row with mode-specific headers (`Recall context: auth token`, `Recall context · u_2..u_6`, `Recall context · msg #14`), accurate pagination/count/byte-range summaries (`2 of 7 results`, `2 of 4 units`, `2.0 KB–6.0 KB / 12.0 KB`), and unescaped `text` body in the expanded MessageSlice block.

### Requirement: Built-in user guide extraction path aligns across disk cache, TUI tip, and client prompt
Grow 启动时（除无副作用只读子命令 `--version`、`grow doctor`、`grow du` 外）SHALL 将内置用户指南 Markdown 释放至 `$GROW_HOME/cache/docs/user-guide/`（由 `GrowPaths::docs_dir().join("user-guide")` 唯一定义），并通过版本与内容哈希 `.stamp` 跳过重复写入及清理已移除的托管 `NN-*.md` 文件。TUI `/docs`（How-to Guides）弹窗底栏路径提示与交互式会话 `<grow_client>` 系统提示词 SHALL 一致指向 `cache/docs/user-guide`，不得引用已废弃的根级 `~/.grow/docs/user-guide/`。内置 `/docs`（`USER_GUIDE`）与 `/tutorial`（`TUTORIAL_TOPICS`）的条目元数据及嵌入式 Markdown 内容 SHALL 与 Grow v3 的实际 `GrowPaths` 分层目录、单一 `config.toml` 配置表（`[pager.*]`、`[permissions]`、`[web_fetch]`、`[retry]`、`[recall]`、`[cli].crash_handler`、`[models].classifier`）、Solaris `v2.0.1` 会话/子会话工具原语（`conversation_*`、`ask_user`、`kill_task`、`task_board`）以及仅回退对话时间线的 `/rewind` 语义保持一致，且不得包含指向已移除 v2 文档（如 plugins、memory、agent-mode）的失效链接。

#### Scenario: 交互式系统提示词与 `/docs` 弹窗路径和实际释放目录一致
- **WHEN** 渲染交互式会话系统提示词以及打开 `/docs`（How-to Guides）弹窗渲染底栏提示
- **THEN** `<grow_client>` 系统提示词指向 `~/.grow/cache/docs/user-guide/`，`/docs` 弹窗底栏显示 `~/.grow/cache/docs/user-guide`（自定义 `GROW_HOME` 时为 `$GROW_HOME/cache/docs/user-guide`），与 `extract_user_guide_docs` 的实际落盘目录完全一致。

#### Scenario: 内置 `/docs` 与 `/tutorial` 目录及文档对齐 Grow v3 配置与路径契约
- **WHEN** 加载编译期嵌入的 `USER_GUIDE` 与 `TUTORIAL_TOPICS` 元数据和正文
- **THEN** 标题摘要与正文均使用 `config.toml` 中的 `[pager]`、`[permissions]`、`[web_fetch]`、`[retry]`、`[recall]` 与 `$GROW_HOME/{state,cache,logs}/` 分层路径，不包含对独立 `pager.toml`、`sandbox.toml`、`.grow/commands/`、跨会话 `memory` 或失效章节链接的引用，且所有教程章节满足单篇不超过 50 行的精简约束。

### Requirement: Headless wait-for-background retains event streaming until background work and root summary turns settle
When `grow -p --wait-for-background` is enabled, the headless event loop SHALL NOT terminate stdout/JSON emission on the initial `"main"` `TurnCompleted` while detached non-monitor background tasks, active child conversations, or `"main"` wake/summary turns remain in progress (up to `background_wait_timeout`), and `RuntimeController::wait_for_background_work` SHALL also wait for `"main"` to settle out of `active` lifecycle before shutdown.

#### Scenario: Subagent or background task triggers a main summary turn under --wait-for-background
- **WHEN** `grow -p --wait-for-background` finishes Turn 1 while a child subagent or background command is still running, and that work finishes and wakes `"main"` for a final summary Turn 2
- **THEN** headless continues streaming Turn 2 deltas and tool events to the emitter, waits until Turn 2 settles (or `background_wait_timeout` expires), and emits the final completion result without truncating Turn 2 during shutdown

### Requirement: Headless event loop reconciles terminal state and output on lag or watch snapshot reconnect
In `crates/codegen/pager/src/headless.rs`, the headless event loop and cancel drain loop SHALL handle both `RuntimeRecvError::Lagged` and `RuntimeEvent::Snapshot` (emitted on Solaris `WatchStream` `slow-observer` reconnect) by draining any already-queued events in order and reconciling `"main"` turn status strictly after the run's pre-submission baseline turn/message watermark against authoritative runtime state (`reconcile_main_turn_for` and `has_pending_background_or_root_work`). Headless SHALL NOT hang waiting for a missed terminal event, SHALL NOT misattribute a prior turn's terminal state on `--resume`, and SHALL backfill missing assistant text, reasoning, tool calls, usage, and structured output cleanly across `Plain`, `Json`, `StreamingJson`, and `StreamingMessagesJson` without duplicating already-emitted prefixes or corrupting JSON/NDJSON output.

#### Scenario: Headless recovers cleanly when receiver delta budget overflows
- **WHEN** a headless run hits `RuntimeRecvError::Lagged` during a heavy streaming burst
- **THEN** headless continues draining non-droppable control/tool/terminal events, reconciles missing buffered output against persisted transcript state, emits valid terminal output (`Json` / `StreamingJson` / `StreamingMessagesJson` / `Plain`), and exits cleanly without hanging

#### Scenario: Headless reconciles when Solaris watch reconnects via Snapshot after turn completion
- **WHEN** Solaris `WatchStream` drops with `slow-observer` across turn completion and `spawn_watch_driver` emits `RuntimeEvent::Snapshot` without replaying `TurnCompleted`
- **THEN** headless detects the durable terminal state via `reconcile_main_turn_for`, populates final text, usage, and structured output without hanging, and honors `--wait-for-background` before exiting

#### Scenario: Resumed headless session does not exit early on a prior completed turn during lag reconciliation
- **WHEN** `grow -p --resume <session_id>` already has completed historical turns and encounters `Lagged` or `Snapshot` while the new turn is still active
- **THEN** reconciliation evaluates only turns created after the pre-submission baseline watermark, sees the run as still active, and waits for the new turn to settle

### Requirement: In-process agent tree reconciliation preserves freshness and binding without timer polling

In the in-process v3 runtime, Pager SHALL reconcile root and child turn lifecycle state via lossless live runtime events (`TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `SubagentUpdated`), deterministic completion paths (`PromptResponse`, `TurnCancelResolved`, `PromptWithdrawalComplete`), and event-driven authoritative `RuntimeEvent::Snapshot` resyncs—without periodic timer-based `QueryPromptStatus` polling or synthetic `"in-process"` control epochs. Every asynchronous turn-reconciliation or cancel-resolution reply SHALL validate `agent_id`, `session_id`, `session_binding_epoch`, and `prompt_id` so a reply from an earlier binding never mutates a rebound view or closes a newer turn.

#### Scenario: Live snapshot settles a stuck child view and reconciles an open root turn
- **WHEN** a `WatchStream` `slow-observer` reconnect or lag recovery delivers a live `RuntimeEvent::Snapshot` while a child view still appears busy (with `SubagentEntry.lifecycle` terminal) and the root view has an open turn
- **THEN** Pager immediately settles the finished child view from the snapshot and emits a single binding-checked `Effect::ReconcileTurnOnSnapshot` for the root turn rather than polling on a timer

#### Scenario: Cancel during TurnSubmitting or failed withdrawal settles without hanging
- **WHEN** the user cancels while a prompt is still `TurnSubmitting` (before Solaris creates a turn) or `withdraw_prompt_for` fails after cancellation already settled
- **THEN** `TurnCancelResolved` or `PromptWithdrawalComplete` reconciles the authoritative in-process `PromptStatusSnapshot` once and transitions `TurnCancelling` cleanly to `Idle` (or reverts to `TurnRunning` with an error toast if cancellation failed while the turn is still running)

#### Scenario: Reply belongs to an earlier binding or prompt
- **WHEN** a `TurnReconciled` or `TurnCancelResolved` reply arrives after the agent view has rebound to a different session, incremented `session_binding_epoch`, or moved to a newer `prompt_id`
- **THEN** Pager discards the stale reply without altering the new view's state or closing the active turn

### Requirement: In-process runtime tool artifacts, event-driven turn reconciliation, and structured tool outputs

The runtime SHALL create the per-session files directory before initializing `ResourcesPersistence` so terminal logs write inside the session directory rather than `/dev`. Pager SHALL NOT emit periodic `Effect::QueryPromptStatus` probes or synthetic `response_control_epoch = "in-process"` identity checks; instead, in-process turn reconciliation on cancel completion, withdrawal failure, and live `RuntimeEvent::Snapshot` resyncs SHALL query `RuntimeController::query_prompt_status_for` directly and consume its typed `PromptStatusSnapshot`. Watch-projected tool events SHALL carry cached tool arguments and structured `ToolOutput` payloads for UI rendering without polluting LLM tool outputs or logging spurious diff deserialization warnings on plain-text strings.

#### Scenario: New session initializes terminal resource persistence in its own directory
- **WHEN** `build_session_toolset` runs for a fresh session whose `session_files_dir` does not yet exist
- **THEN** `session_files_dir` is created before `ResourcesPersistence::local` initializes and resource/terminal paths stay inside `session_files_dir`

#### Scenario: Slow submission stays cleanly in TurnSubmitting without synthetic epoch warnings
- **WHEN** a submitted prompt remains in `TurnSubmitting` while a `UserPromptSubmit` hook runs beyond 2 seconds in the in-process runtime
- **THEN** Pager fires no periodic `QueryPromptStatus` probe and displays no `"Status unconfirmed…"` or control-epoch mismatch warning, settling deterministically when `TurnStarted`, `QueueUpdated`, or `PromptResponse(Err)` arrives

#### Scenario: Edit tool completes and renders structured diff hunks cleanly
- **WHEN** an edit tool (`search_replace` or `write`) completes via `grow-runtime`
- **THEN** `RuntimeEvent::ToolCallState` supplies `raw_input` and structured `raw_output` so Pager extracts edit hunks without warning, and non-object `raw_output` values are ignored cleanly by `extract_edit_hunks`

### Requirement: Child conversation status queries and snapshot hydration settle without watchdog heartbeats

In the in-process v3 runtime, Pager SHALL NOT maintain polling watchdog heartbeat timers (`last_prompt_event_at` / `ObservationUnknown`) that mark long-running root or child turns as unconfirmed; `RuntimeController::query_prompt_status_for` MUST continue resolving open child `conversation_id`s to their owning session and child turn state, and authoritative `RuntimeEvent::Snapshot` hydration MUST settle finished child views cleanly.

#### Scenario: Active subagent streams tokens and tools for an arbitrary duration without watchdog warnings
- **WHEN** a subagent runs and streams `TurnStarted`, `ReasoningDelta`, `TextDelta`, `ToolCallState`, or `ToolProgress` events past 30 seconds
- **THEN** Pager arms no watchdog timer and never displays `"Status unconfirmed…"` for the child view

#### Scenario: Prompt status query resolves a running or completed child conversation
- **WHEN** `RuntimeController::query_prompt_status_for` is invoked with an open child `conversation_id`
- **THEN** the controller locates the owning session, inspects that child conversation's turns and active lifecycle, and returns authoritative `Running` or `Terminal` status rather than `None`

### Requirement: Pager projects server queue state through a single per-session prompt_id source of truth

Pager SHALL project server-authoritative queue state and unconfirmed in-flight optimistic echoes through a single per-session `ServerQueueProjection` owned by `AgentSession` keyed by `prompt_id`, without maintaining duplicate `AppView`-level `shared_prompt_queues` or `optimistic_prompt_echoes` hash maps. Authoritative `RuntimeEvent::QueueUpdated` and live same-session `RuntimeEvent::Snapshot` broadcasts SHALL confirm matching optimistic echoes, preserve still-unconfirmed tail echoes (so an in-flight checkpointed send is never silently dropped), and automatically dispatch any parked Send-Now `Effect::QueueInterject` with the confirmed item's version. Session rebind (`bind_session_id` / `unbind_session_id`), replay entry (`begin_replay_window`), full replay `Snapshot` hydration, and explicit `/rewind` (`dispatch_rewind_success`) SHALL clear stale optimistic echoes so queue state never leaks across sessions or `/rewind`.

#### Scenario: Partial confirmation preserves still-unconfirmed echoes and dispatches parked Send-Now
- **WHEN** the user submits two plain prompts `P1` and `P2` while a turn is running (creating unconfirmed echoes `[P1, P2]`), triggers Send-Now on `P1` before confirmation, and then receives `RuntimeEvent::QueueUpdated([P1(v1)])`
- **THEN** `ServerQueueProjection` marks `P1` confirmed, retains `P2` as unconfirmed at the tail (`[P1(v1), P2]`), clears `P1` from the unconfirmed set, and emits `Effect::QueueInterject { id: P1, expected_version: 1 }`

#### Scenario: Switching sessions or receiving a rewind snapshot clears stale server queue state
- **WHEN** an `AgentView` holds queued items or an unconfirmed optimistic echo for session A and either binds to session B (`bind_session_id`), unbinds (`unbind_session_id`), or receives a `/rewind` `RuntimeEvent::Snapshot` with an empty `draft_queue`
- **THEN** `ServerQueueProjection` clears all items, unconfirmed markers, and parked Send-Now state from session A and re-syncs the QueuePane
