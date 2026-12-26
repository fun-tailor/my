# SPEC.md — my 工具箱管理器

## 1. 目标

把日常小工具（Rust / Python / C++ CLI 与 GUI）集中到一个可 PATH 直调、可整文件夹迁移、可搜索分类的工具箱。

核心约束：
- **可直接调用**：`tree` 等价 `my run tree`（`<root>\bin` 入 PATH）
- **可 scale**：丢一个项目进 `projects/` + `my sync` 即注册
- **可迁移**：备份 `<root>\`，复制到别的机器，`my backup relocate` 修复路径即用
- **响应快**：`my` 自身用 Rust 写，常驻路径不扫描
- **Windows 优先**：shell 细节（`#` 注释符等）留待后续跨平台适配

## 2. 目录布局

```
C:\my\
├── CONTRACT.md            # 工具作者契约（本 SPEC 第 13 节导出）
├── README.md
├── _meta\                 # 下划线前缀，避免与项目名冲突
│   ├── config.toml        # my 全局配置
│   ├── categories.toml    # 分类类纲（全局唯一定义）
│   ├── manifest.json      # 工具索引（唯一真相源）
│   └── shim_cache\        # 每个工具一行记录，shim 快速读取
│       ├── tree
│       └── rsdocs
├── projects\              # 一 folder 一项目
│   ├── rsdocs\
│   │   ├── my.toml
│   │   ├── Cargo.toml
│   │   └── target\release\rsdocs.exe
│   └── tree\
│       ├── my.toml
│       ├── tree.exe
│       └── tree.ini        # exe 依赖的同目录配置
└── bin\                   # 加入 PATH
    ├── my.exe             # 工具本体（真身）
    ├── tree.exe           # shim（my.exe 的硬链接/副本）
    └── rsdocs.exe
```

路径约定：manifest 与 shim_cache 中一律存**相对 `<root>\` 的路径**，外部引用项目除外（见 §10）。这是「整文件夹迁移」的前提。

## 2.5 初始化与 root 确定

**`my.exe` 必须位于 `<root>\bin\my.exe`，才能从自身位置自动推断 root。**

```
if --root 指定:
    root = <dir>
else:
    exe = current_exe()
    if exe.parent().file_name() == "bin":
        root = exe.parent().parent()        # <root>\bin\my.exe → <root>
    else:
        error:
          "my.exe 不在 <root>\bin\ 下，无法推断 root。
           请用 --root 指定，或先把 my.exe 复制到 <root>\bin\。"
```

### 2.5.1 `my init-root`

```
my init-root [--root <dir>] [--add-path] [--force]
```

创建/写入：

```
<root>/
├── _meta/                    # 创建
│   ├── config.toml           # 生成（root + root_hash + 默认值）
│   ├── categories.toml       # 生成（默认类纲）
│   ├── manifest.json         # 生成（{"version":1,"tools":{}}）
│   └── shim_cache/           # 创建空目录
├── projects/                 # 创建空目录
├── bin/
│   └── my.exe                # 若源 != 目标，复制 current_exe 到此
├── CONTRACT.md               # 导出（等价 my contract --write <root>）
└── README.md                 # 简短说明
```

选项与已有文件：

- `--add-path`：顺手执行 `my backup path`（把 `<root>\bin` 加入 HKCU PATH）。
- `--force`：覆盖已存在的 `config.toml`（默认不覆盖，已存在则跳过并提示）。**只重写 config.toml**，不重置 `manifest.json`、`categories.toml`、`projects/` 或 `shim_cache/`。
- `--root <dir>`：指定 root；若当前 `my.exe` 不在该 root 的 `bin\` 下，复制过去。
- 缺失的 `categories.toml` / `manifest.json` 才生成；`CONTRACT.md` 刷新为当前模板；`README.md` 仅在缺失时生成。
- 可重复执行：已有内容按上述规则保留，失败的步骤修复后重跑即可。

输出 checklist：

```
✓ 创建目录结构 C:\my\
✓ 复制 my.exe → C:\my\bin\my.exe
✓ 生成 _meta\config.toml   (root = "C:/my")
✓ 生成 _meta\categories.toml
✓ 生成 _meta\manifest.json
✓ 导出 CONTRACT.md
! PATH 未包含 C:\my\bin，请运行 `my backup path`（或加 --add-path）

下一步：把工具放进 projects\ 后运行 `my sync`
```

### 2.5.2 uninitialized 状态

启动时先确定 root，再读 `_meta/config.toml`：

```
读 _meta/config.toml
├─ 存在 → 正常流程（root 一致性检查等，见 §4.1）
└─ 不存在 → 进入 uninitialized 状态：
    - 命令 ∈ {init-root, help, version, --help, --version, -h, -V}
      或子命令的 --help / -h → 正常执行
    - 其他命令（含 shim 调用）→ 报错退出（exit 2）：
        "my 尚未初始化。
         请运行 `my init-root` 创建工具箱结构。
         （若 my.exe 在 <root>\bin\ 下会自动推断 root；
           否则用 `my init-root --root <dir>`）"
```

- **正常路径**：把 `my.exe` 放 `C:\my\bin\` → 跑 `my init-root` → 完成。
- **误放路径**：把 `my.exe` 放 Downloads 直接跑 → 任何业务命令都报「未初始化」；`my init-root --root C:\my` 把它归位。
- **shim 误调**：未初始化时 `bin\tree.exe` 被调用 → 同样报「my 尚未初始化」，不静默失败。

### 2.5.3 与 `my backup` 的职责分界

`init-root` 是**首次建结构**，`backup relocate` 是**移动后修路径**，职责分开：

| 场景 | 命令 |
|---|---|
| 全新搭 `my\` | `my init-root [--add-path]` |
| 整文件夹复制到新机器 | `my backup wizard`（内含 relocate + path） |
| 文件夹被移动 | `my backup relocate` |
| 只是 PATH 没加 | `my backup path` |

## 3. 数据模型

### 3.1 `_meta/config.toml`

```toml
[root]
# 上次 setup 时的 root（绝对路径）。启动时与 current_exe 推出的实际 root 比对。
root = "C:/my"
root_hash = "sha1:..."   # root 字符串的 hash，用于检测移动

[python]
# Python 工具 runner 解析链的首选，可被项目 my.toml 覆盖
runner = "auto"          # auto | uv | python | python3 | 绝对路径
# auto 解析顺序: python → python3 → uv run

[shim]
default_mode = "shim"    # shim | symlink | copy
# 默认 shim：唯一同时满足「PATH 直调 + 配置文件依赖 + 无需特权」

[behavior]
shim_timeout_ms = 30000  # 超时保护（非 detach 模式）

[resolve]
# 工具 my.toml 未写 [package].aliases 字段时，是否从全英文工具名自动推导缩写
auto_acronym = true      # 默认开启；false 时不动态推导（新生成的 my.toml 会写入 aliases = []）
```

### 3.2 `_meta/categories.toml`

类纲树，定位为「编写 my.toml 时的分类参照 + 搜索筛选」，不参与 keywords 匹配。

```toml
# 每项: id, name, aliases(搜索用), children
[[category]]
id = "lang"
name = "编程语言"
aliases = ["language", "dev"]

  [[category.children]]
  id = "lang.rust"
  name = "Rust"
  aliases = ["rs", "cargo"]

  [[category.children]]
  id = "lang.python"
  name = "Python"
  aliases = ["py", "uv"]

[[category]]
id = "media"
name = "影音"
aliases = ["av"]

  [[category.children]]
  id = "media.audio"
  name = "音频"
  aliases = ["mp3", "music"]

  [[category.children]]
  id = "media.video"
  name = "视频"
  aliases = ["mp4", "ffmpeg"]

[[category]]
id = "doc"
name = "文档"
aliases = ["docs", "readme"]

[[category]]
id = "gui"
name = "图形界面"
aliases = ["window"]

[[category]]
id = "misc"
name = "杂项"
aliases = ["other"]
```

### 3.3 项目 `my.toml`（完整 schema）

```toml
[package]
name = "tree"
version = "0.1.0"
description = "增强版 tree：彩色、按大小排序、忽略规则"
# category 可选，引用 categories.toml 的 id，可含点
category = "misc"
# keywords 搜索用（也可被 my #关键词 命中）
keywords = [
  "tree",
  "dir",
  "目录",
  "树",
]
# aliases 直接调用用（不参与搜索）；可自由修改，[] 表示禁用自动推导。
# 省略该字段时按 config.toml [resolve].auto_acronym 动态推导；非全英文工具名不支持简化/别名。
aliases = ["t"]

[[bin]]
name = "tree"
kind = "exe"                            # exe | python
path = "target/release/tree.exe"        # kind=python 时为 .py 路径

  # 可选：包装能力（仅 shim 模式生效）
  [bin.env]                             # 注入环境变量
  MY_TREE_COLOR = "auto"

  [bin.args_prefix]                     # 固定前置参数（可选）
  # args_prefix = ["--color=auto"]

  [bin.behavior]
  detach = false                        # true: spawn 后不 wait，立即退出
  reserved = false                      # true: 工具名与 my 保留字冲突时声明
  shadow = false                        # 预留自述字段；my 不检查/不提示系统命令同名
  priority = 10                         # 同名/别名冲突时高者胜出
  simplify = true                       # false: 高危工具禁用前缀/别名/缩写，强制全名调用
  # mode = "shim"                       # 可选: shim | symlink | copy；缺省取全局 [shim].default_mode

  [bin.python]                          # 仅 kind=python 有效
  runner = "auto"                       # auto | uv | python | python3 | 绝对路径
  entry = "main"                        # 可选：调用 module.main()

[build]
cmd = "cargo build --release"           # my build tree 触发
cwd = "."                               # 相对项目根

[extra]
# 自由字段，my 不解释，供工具自己用
```

`# auto-generated` 标记：由 `my sync` 自动生成的 my.toml 首行带此注释，`my edit` 时可提示。生成模板会把自动推导的缩写直接写入 `[package].aliases`（受 `[resolve].auto_acronym` 控制），用户可自行修改；非法别名项静默忽略，不阻断项目解析。

### 3.4 `_meta/manifest.json`

```json
{
  "version": 1,
  "generated_at": "2026-01-01T00:00:00Z",
  "tools": {
    "tree": {
      "name": "tree",
      "project": "projects/tree",
      "kind": "exe",
      "exe": "projects/tree/target/release/tree.exe",
      "shim": "bin/tree.exe",
      "shim_mode": "shim",
      "category": "misc",
      "keywords": ["tree", "dir", "目录", "树"],
      "description": "增强版 tree",
      "detach": false,
      "reserved": false,
      "priority": 10,
      "shadow": false
    },
    "pytool": {
      "name": "pytool",
      "project": "projects/pytool",
      "kind": "python",
      "exe": "projects/pytool/main.py",
      "shim": "bin/pytool.exe",
      "shim_mode": "shim",
      "detach": false,
      "priority": 10,
      "shadow": false
    },
    "external_tool": {
      "name": "external_tool",
      "external": true,
      "external_path": "D:/code/ext/tool.exe",
      "portable": false,
      "shim": "bin/external_tool.exe",
      "shim_mode": "shim",
      "priority": 10,
      "shadow": false
    }
  }
}
```

- `project` 相对 root；外部引用项目用 `external: true` + `external_path` 绝对路径。
- 每个工具还可记录 `aliases`（归一化后的显式别名）、`aliases_auto`（my.toml 缺失 aliases 字段时为 true，按 `[resolve].auto_acronym` 动态推导）与 `simplify`（默认 true）。
- `portable`: 外部引用时为 `false`（迁移后会断链，`my doctor` 标「不可迁移」）。
- 同名冲突的落败项不放进 `tools`，放在可选的顶层 `shadowed` 列表中，并带 `shadowed_by` 指向胜出项；落败项不生成 shim，仍可用 `my run projects/<project>/<tool>` 直调。

### 3.5 `_meta/shim_cache/<name>`

单行、制表符分隔，供 shim 在 ~3ms 内读取：

```
kind\tmode\ttarget_path\tdetach
exe\tshim\tprojects/tree/target/release/tree.exe\t0
python\tshim\tprojects/pytool/main.py\t0
exe\tshim\tprojects/guiapp/app.exe\t1
```

外部引用项目 `target_path` 为绝对路径。

## 4. 运行时机制

### 4.1 `my.exe` 启动流程

```
0. 无参数启动（双击 `my.exe` 场景）：
   - 进程独占新控制台（资源管理器双击、stdio 为终端、控制台仅当前进程）：
       打印帮助后，以 my.exe 所在目录为 cwd 启动 `cmd.exe /K` 并等待；
       窗口保持打开，可继续输入 `my` 等命令，输入 exit 退出
   - 从已有 cmd/PowerShell 直接运行 `my`：仅打印帮助并退出 0
0b. 解析早期命令（不依赖 root）：
   - help / version / -h / --help / -V / --version / 子命令 --help → 直接输出，退出 0
   - 其余命令继续确定 root
1. 定位 root（见 §2.5）：
   - 仅当 current_exe().parent() 名为 "bin" 时可自动推断 actual_root = parent().parent()
   - 否则 root 未定
2. 读 _meta/config.toml
   - 不存在（或 root 未定）→ uninitialized：
       · init-root → 正常执行（--root 可显式指定）
       · 其它（含 shim 调用）→ 报「my 尚未初始化」并 exit 2
3. root 一致性检查（init-root / backup relocate 除外）：
   若 config.root_hash != hash(actual_root)：
     向 stderr 打印 warning（不阻塞执行，继续）：
     "my 文件夹疑似被移动（记录: C:/my，当前: E:/tools/my）。
      请运行 `my backup relocate` 重新适配。"
4. 取 stem = current_exe().file_stem()
   - stem == "my"  → cli::run()（§5 / §5.1）
   - 其它          → shim::run(&stem)
```

### 4.2 argv[0] 分发（rustup 模式）

- `bin\my.exe` 真身。`bin\<tool>.exe` 是 `my.exe` 的**硬链接**（同盘零空间）；硬链接失败则复制。
- `my.exe` 启动时取 `current_exe().file_stem()` 分流。

```rust
fn main() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let root = locate_root(&exe);              // 仅 exe 在 <root>\bin\ 下时可得
    ensure_initialized_or_route(&exe, root)?;  // 未初始化拦截见 §2.5.2
    let stem = exe.file_stem().unwrap().to_string_lossy().to_string();
    if stem.eq_ignore_ascii_case("my") { cli::run(&root)?; } else { shim::run(&root, &stem)?; }
    Ok(())
}
```

### 4.3 shim 执行流程

```
读 shim_cache/<name>
├─ kind=exe, detach=0  → spawn(target, args)，透传 stdio，wait，exit(code)
├─ kind=exe, detach=1  → spawn，stdio=null，Windows 加
│                        CREATE_NEW_PROCESS_GROUP|DETACHED_PROCESS，exit(0)
└─ kind=python         → 解析 runner 链，spawn(runner, [script, args...])
                         透传 stdio，wait，exit(code)
```

runner 解析链（kind=python）：
```
项目 my.toml [bin.python].runner
  → 全局 config.toml [python].runner
    → "auto": 依次探测 python → python3 → uv run
```
`runner = "uv"` 时实际执行 `uv run <script> <args>`。

### 4.4 shim 模式对比

| 模式 | PATH 直调 | 配置文件依赖 | 无需特权 | 参数改写 | 启动开销 |
|---|---|---|---|---|---|
| **shim（默认）** | ✅ | ✅ | ✅ | ✅ | ~5ms |
| symlink | ✅ | ⚠️ `current_exe()` 返回链接路径 | ❌ 需开发者模式 | ❌ | 0 |
| copy | ✅ | ❌ exe 与配置分离 | ✅ | ❌ | 0 |

**默认且推荐 shim。** `my link <tool> --mode copy` 时，`my sync` 检测到 exe 旁存在非 exe 文件（.json/.ini/.toml/.dll 等）直接**告警并拒绝**。

## 5. 命令集

```
my sync                       # 扫描 projects/ → 更新 manifest → 重建 shims
my init-root [--root <dir>] [--add-path] [--force]   # 首次初始化 root（§2.5）
my list [-v] [--category X] [--names-only]   # 列出工具（--names-only 仅全名，供补全）
my search <query>             # 搜索（name/keywords/category/description）
my run <tool> [args...]       # 运行
my which <tool>               # 打印真实 exe/脚本路径
my path <tool>                # 同上，脚本友好
my build [tool]               # 触发 my.toml 的 [build].cmd
my add [--copy] <dir>         # 注册工具（默认外部引用；--copy 复制进 projects/）
my remove <tool>              # 从 manifest 移除 + 删 shim
my link <tool> --mode M       # 切换暴露模式 shim|symlink|copy
my edit <tool>                # 打开项目 my.toml
my init [--force]             # 当前目录探测 → 生成 my.toml
my init-categories            # 重新生成/重置 _meta/categories.toml
my doctor                     # 体检：PATH、断链、同名冲突、root 一致性、外部引用
my contract [--write <dir>]   # 打印/导出 CONTRACT.md
my backup [sub]               # 备份/适配子命令组（见 §11）
my completion powershell      # 输出 PowerShell 全名补全脚本（cmd 不提供补全）
my help / my version
```

### 5.1 一级调用（`my tree` 等价 `my run tree`）与输入简化

`argv[1]` 逐级解析并 fallback；**每一级只要唯一命中就执行，多个命中时列出候选并退出非 0，不自动选择**：

```
argv[1] 精确匹配保留字        → 走 my 子命令（保留字必须全名，不参与前缀匹配）
argv[1] == "--"              → 强制 run（my -- list 等价 my run list）
argv[1] 精确匹配工具全名      → 直接执行，不输出额外提示（大小写不敏感）
唯一前缀匹配（仅全英文工具且 simplify=true）→ 简化执行
alias / 自动缩写精确匹配      → 简化执行
都失败                       → 报错并提示 `my search <argv[1]>`
```

- **全英文限制**：只有纯 ASCII 且含英文字母的工具名参与拆词、缩写、前缀匹配、手动别名；含中文等非 ASCII 字符的工具名只能全名调用。
- **自动缩写**：按 `_`、`-`、空白、大写字母边界拆词，每词取首字母并转小写（`rs_docs` / `RustDocs` → `rd`，`rsdocs` → `r`）。单字母自动缩写只在唯一时生效；多个工具派生同一单字母或与手动别名冲突时 `my sync` 告警且该自动单字母不被自动选中，手动 `aliases` 仍生效。
- **`[package].aliases`**：存在该字段时完全以文件内容为准（`aliases = []` 禁用自动推导）；字段缺失时才按 `[resolve].auto_acronym` 动态推导。非法项（空串、含空白/路径分隔符、保留字、`my`、`-` 开头、非字符串）静默忽略，不阻断解析。别名统一按小写匹配，manifest key 保留原样。
- **冲突**：别名之间冲突由 `my sync` 告警，按 `priority`（同优先级按稳定项目路径顺序）胜出；别名不得占用任何工具全名。
- **高危工具**：`[bin.behavior].simplify = false` 时禁用该工具的前缀与别名/缩写，只能用全名调用（或 `my run <全名>` / PATH 直调）。
- **简化提示**：通过前缀 / 别名 / 缩写调用时，在 stdout 最上方输出一次 `→ <工具全名>`；全名调用、PATH 直调 `bin\<name>.exe`、`my run ...` 不输出。
- **列表显示**：`my list` 在工具名后显示生效别名，如 `rs_docs (rd, doc)`（显式与动态自动推导的别名均计入）。
- **PATH 直调与 `my run`**：`bin\<name>.exe` 与 `my run <tool>` 不参与简化或别名解析；`my list --names-only` 输出供补全使用的工具全名（排除保留字）。

保留字集合：
```
sync, init-root, list, search, run, which, path, build, add, remove, link,
edit, init, init-categories, doctor, contract, backup, completion, help, version,
-h, --help, -V, --version
```

未初始化时只放行 `init-root`、`help`、`version` 及其 help/version 选项形式（见 §2.5.2）。

冲突处理：
- 工具名恰好是保留字（如工具叫 `list`）→ `my list` 走 my 子命令，工具走 `my run list`；`bin\list.exe` shim 仍可直接调用。
- `my doctor` 检测到「注册工具名 ∈ 保留字」→ 警告，建议改名或在 my.toml 标 `[bin.behavior].reserved = true` 说明。

## 6. 搜索与分类

### 6.1 匹配规则

对 `name / keywords / category(含祖先 id) / description` 做**大小写不敏感子串匹配**；多个词为 AND。`-` 前缀排除。`#xxx` 条件同时兼容「分类过滤」与「搜索文本匹配」：命中分类前缀（含祖先）**或**上述任意搜索字段包含 `xxx`（因此 `my #关键词` 可搜 `keywords`）。

```
my search tree          # 命中 name 或 keywords 含 tree
my search rust          # 命中 category 含 lang.rust 或 keywords 含 rust
my search #lang.rust    # 精确按分类前缀过滤（Windows cmd 可用）
my #music               # 分类或 keywords/name/category/description 命中 music
my search mp3 -audio    # 含 mp3 且不含 audio
```

### 6.2 分类继承

`category = "lang.rust"` 自动归属 `lang`、`lang.rust` 两级；`my list --category lang` 包含其下所有子类。

### 6.3 `my #doc` 的说明

Windows 优先：`cmd.exe` 中 `#` 非注释符，`my #doc` 可用。bash/zsh/PowerShell 中 `#` 是注释起始符，需加引号 `my "#doc"`。**主推 `my search doc`**，跨 shell 一致。CLI 解析器接受 `#` 开头的首个参数作为 search 查询（引号内传入时）；`#xxx` 与 `my search #xxx` 一样同时匹配分类前缀和 keywords/name/category/description 文本。跨平台 shell 细节留待后续适配。

## 7. Python 工具支持

- `my.toml` 中 `[[bin]] kind = "python" path = "main.py"`。
- `my sync` 生成 shim，shim_cache 记 `kind=python`。
- 运行时由 shim 解析 runner 并 `spawn(runner, [script, args...])`。
- `runner = "auto"` 解析顺序：`python → python3 → uv run`。
- 依赖管理交给外部（`uv` / `venv`），my 不托管；`my.toml [extra]` 可放 `requires = [...]`，`my doctor` 提示但不自动装。
- 可选 `[bin.python].entry = "main"` → 生成 `python -c "import main; main.main()"` 形式调用。

## 8. 配置文件依赖语义

关键结论：**shim 模式下 exe 的 `current_exe().parent()` 是真实目录**，同目录的 json/ini/toml 配置可正常读取。

| 工具定位资源的方式 | shim | symlink | copy |
|---|---|---|---|
| `current_exe().parent()` | ✅ 真实目录 | ⚠️ 链接所在目录 | ❌ bin 目录 |
| 相对 cwd | ✅ | ✅ | ✅ |
| 相对 `argv[0]` | ❌ argv[0] 是 shim 名 | ❌ | ❌ |

**契约强制：工具必须用 `current_exe()` 或 cwd 定位资源，禁止用 `argv[0]`。**

`my sync` 在生成 copy 模式 shim 前检测：若 exe 同目录存在 `.json/.ini/.toml/.yaml/.dll/.cfg` 等，**拒绝并提示改用 shim**。

## 9. GUI / detach 行为

`[bin.behavior] detach = true`：
- shim `Command::spawn()` 后**不 wait**，立即 `exit(0)`。
- 子进程 `stdin/stdout/stderr` 全部 `Stdio::null()`，避免终端挂起。
- Windows：`creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS)`。
- 用途：GUI 工具、常驻后台服务。CLI 工具保持 `detach = false`。

## 10. `my sync` 与 `my add` 流程

### 10.1 `my sync`

遍历 `projects/*/`：

```
有 my.toml        → 读它
无 my.toml        → 探测（exe 优先，其次 .py）
                    → 写一份 my.toml（首行 # auto-generated；按 [resolve].auto_acronym 写入推导出的 aliases）
                    → 继续注册
```

探测规则：
- `target/release/*.exe`、`build/**/*.exe`、项目根 `*.exe`（排除 `target/debug`）
- 找不到 exe → 找 `*.py`（优先 `main.py`，否则第一个）
- 都找不到 → 跳过，列出「未识别，请手写 my.toml」

之后：
1. 写 manifest.json + shim_cache/*（记录 aliases / aliases_auto / simplify）；别名冲突按 `priority` 胜出并在 sync 输出告警（单字母自动缩写冲突不自动选中，同告警）。
2. 为每个工具建硬链接（失败则 copy）`bin/<name>.exe`。
3. 冲突检测：同名按 `priority` 胜出，落败者记 `shadowed_by`。
4. copy 模式 + 邻接配置 → 告警并跳过。
5. 校验 `bin/my.exe` 存在且哈希未变。

### 10.2 `my init`

在工具所在目录执行：

```
cd I:\code\mytool
my init
```

行为：
- 探测当前目录：有 `*.exe` → `kind = "exe"`，path 填探测到的；只有 `*.py` → `kind = "python"`，path 填入口脚本；都没有 → 生成空模板让用户填。
- 已存在 my.toml → 不覆盖，提示 `--force`。
- 生成的 my.toml 内嵌类纲注释模板：

```toml
[package]
name = "mytool"
# 分类（从下列类纲选 id，完整定义见 _meta/categories.toml）：
#   lang         编程语言
#     lang.rust  Rust        lang.python  Python
#   media        影音
#     media.audio  音频(mp3)  media.video  视频(mp4)
#   doc          文档
#   gui          图形界面
#   misc         杂项
# category = "misc"
keywords = []
# aliases: 直接调用用的简写/别名（不参与搜索）；自动推导结果写入此处，可自由增删，[] 表示禁用
aliases = ["mt"]
description = ""

[[bin]]
name = "mytool"
kind = "exe"
path = "mytool.exe"
```

### 10.3 `my add`

**默认语义：外部引用**。

```
cd I:\code\mytool
my init        # 生成 my.toml
my add         # 注册当前目录（外部引用）
```

- manifest 记 `external: true` + `external_path` 绝对路径，`portable: false`。
- `my doctor` 标「不可迁移」。
- shim 仍生成（`bin\mytool.exe`），PATH 直调可用。
- 源目录改动（重新编译 exe）不需要 sync，因为外部引用直接指向该 exe。

**`my add --copy`**：

- 把当前目录的**可执行文件**复制进 `projects/<name>/`，再注册。
- 复制范围：只复制 `*.exe`（或 `kind=python` 时复制 `*.py` + 同目录非代码文件）。
- **提醒**：`my add --copy` 只复制 exe，exe 依赖的同目录配置（.json/.ini/.dll 等）**不会自动复制**；若工具依赖同目录配置，请手动把配置文件一并放入 `projects/<name>/`，或改用默认的外部引用模式。
- 复制后 `portable: true`，可整文件夹迁移。

## 11. `my backup` 子命令组

职责分界（与 `init-root` 不重叠）：

| 场景 | 命令 |
|---|---|
| 全新搭 `my\` | `my init-root [--add-path]`（§2.5；创建结构，不修复旧路径） |
| 整文件夹复制到新机 | `my backup wizard`（relocate + path） |
| 文件夹被移动 | `my backup relocate` |
| 只是 PATH 没加 | `my backup path` |

```
my backup               # 无子命令 → 交互式 wizard（同 my backup wizard）
my backup path          # 把 <root>\bin 加入用户 PATH（幂等，改 HKCU）
my backup relocate      # 重新适配当前 root（同义: my backup root）
my backup check         # 体检：PATH、root 一致性、非 ASCII、断链
my backup wizard        # 交互式向导（同义: my backup config）
```

### 11.1 `my backup path`

读 `HKCU\Environment\Path`，判断是否含 `<root>\bin`。不含则追加，并提示「需重启终端生效」。幂等，重复执行不重复添加。

- 写入用户 PATH 的项必须使用 Windows 本机反斜杠格式（如 `C:\my\bin`）；禁止写入 `C:/my/bin`（Windows PATH 不识别）。
- 若 PATH 中已有旧版本写入的等价正斜杠项，`my backup path` 原地修复为反斜杠格式，不重复追加。
- 比较 PATH 项时仍兼容正斜杠/大小写/`%VAR%` 展开，避免误伤用户已有条目。
- 注册表写入成功后，向所有顶层窗口广播 `WM_SETTINGCHANGE`（`HWND_BROADCAST`，`lParam="Environment"`，`SendMessageTimeoutW` + `SMTO_ABORTIFHUNG`，超时 1000ms），让 `explorer.exe` 等壳进程刷新环境块。此后从桌面/开始菜单**新启动**的终端立即继承新 PATH；已经打开的终端需重开。
- PATH 已包含目标且无需改写时，`my backup path` 也会再广播一次，修复“条目已存在但壳进程环境块仍是旧的”的情况。
- 写入时沿用原 `REG_EXPAND_SZ` / `REG_SZ` 类型，避免破坏 `%SystemRoot%` 等可展开变量。

### 11.2 `my backup relocate`

以 `current_exe()` 推出的新 root 为准，重写 config.toml 中的绝对路径（PATH 里的 bin 路径、python runner 的绝对路径、外部引用项目的路径），更新 `root` + `root_hash`。

非 ASCII 检测：`actual_root` 含非 ASCII 字符（中文/空格）时 warning：

> "路径含非 ASCII（中文/空格）：`E:\工具\my`。部分工具（如旧版 python、C++ 运行时）对非 ASCII 路径支持不佳，建议迁移到纯 ASCII 路径如 `E:\tools\my`。"

### 11.3 `my backup check`

- PATH 是否含 `<root>\bin`
- `config.root_hash` 与 `actual_root` 是否一致
- `actual_root` 是否含非 ASCII
- 外部引用项目是否存在（`external_path` 可达）
- shim 是否断链、有无同名冲突

### 11.4 `my backup wizard`

交互式：依次执行 `check` → 问几个问题（是否加 PATH、是否 relocate、是否备份）→ 执行 → 写 config.toml。直接 `my backup` 等价于进入此向导。

## 12. 迁移与备份

- manifest/shim_cache 全存**相对路径**（外部引用项目除外）。
- 迁移流程：打包 `<root>\` → 新机解压 → 运行 `my backup wizard`（或手动 `my backup path` + `my backup relocate`）→ 完成。
- `my backup relocate` 重建所有 shim（硬链接可能因跨盘失效）并修复 manifest。
- `my doctor` 校验：PATH 含 bin、每个 shim 可解析、无断链、无同名冲突、root 一致性、外部引用可达性。
- `my.exe` 自身升级：替换 `bin\my.exe` 后必须 `my sync` 重建 shim（硬链接已指向旧 inode）。
- 体积：日常发布使用 `cargo build --release`（`Cargo.toml` 已启用 `opt-level="s"`、thin LTO、`panic="abort"`、strip）。shim 在 NTFS 同盘为硬链接，不重复占用磁盘空间（资源管理器仍显示与 `my.exe` 相同的逻辑大小）；只有不支持硬链接的文件系统才回退为副本。

### 12.1 PowerShell 补全

`my completion powershell` 输出 `Register-ArgumentCompleter -Native -CommandName my ...` 脚本（用法：`my completion powershell | Invoke-Expression`）：

- 仅在 `my <Tab>` 的第一个参数位置补全工具**全名**（不含别名/缩写/保留字；也支持中文全名），后续工具参数位置不补全。
- 候选来自 `my list --names-only`（读 manifest，逐行输出生效工具全名，排除保留字）。
- cmd 不提供补全脚本/补全器。

## 13. CONTRACT.md（工具作者契约）

````markdown
# my 工具契约（CONTRACT）

面向：要把工具接入 my 工具箱的开发者
适用：my 0.x（Windows 优先）

---

## 0. 一句话

你的 exe / 脚本会被 my 以 **shim** 方式暴露到 PATH。调用时 `argv[0]` 是
shim 名、且可能被调用方任意改写；**定位资源请用 `current_exe()`（或
`__file__`），不要用 `argv[0]`，也不要假设 cwd**。按本契约做，PATH 直调、
同目录配置、GUI detach、一级调用都能正常工作。

---

## 1. 调用模型

### 1.1 shim 机制

- `bin\my.exe` 是 my 真身。每个工具在 `bin\<tool>.exe` 有一个 shim
  （`my.exe` 的硬链接，失败时副本）。
- 直接敲 `tree` → 实际执行 `bin\tree.exe`（shim）→ shim 读
  `_meta\shim_cache\tree` 得到真实路径 → `spawn` 真身 → 透传 args/stdio/exit code。
- 敲 `my tree` 或 `my run tree` → 走 my 的 CLI 分发，最终同样 spawn 真身。

对工具而言，三种调用方式最终都是「真身被 spawn」，但 **argv[0] 不可依赖**：

| 调用方式 | 真身 argv[0] |
|---|---|
| `tree`（PATH 直调 shim） | 由 shim 设置，可能是真身路径或 `tree` |
| `my tree` | 同上 |
| `my run tree` | 同上 |
| 用户手动 `projects\tree\tree.exe` | 用户输入的原样 |

**结论：不要从 argv[0] 推路径。用 `current_exe()`。**

### 1.2 调用路径总结

```
PATH 直调:  tree …            → bin\tree.exe (shim) → 真身
一级调用:   my tree …         → my CLI → 真身
显式:       my run tree …     → my CLI → 真身
强制 run:   my -- list …      → 绕过保留字，跑名为 list 的工具
```

---

## 2. 命名规则

- 工具名（`my.toml [package].name` 或 `[[bin]].name`）**不可为 `my`**。
- 工具名**可以是 my 保留字**（如 `list`、`sync`），但此时：
  - `my list` 走 my 子命令，**不会**调用你的工具；
  - 调用必须用 `my run list`，或直接 `bin\list.exe`；
  - 建议在 `my.toml` 标 `[bin.behavior].reserved = true` 并在 description 说明。
- 工具名**可以覆盖系统命令**（如 `tree`）；`my` 不阻止、不检查也不提示，
  `shadow` 仅作预留自述字段，是否填写由工具作者自定。
- 工具名建议：全小写、无空格、ASCII；中文名可用但 PATH 直调在部分终端有坑。
  - **只有全英文（纯 ASCII）工具名**参与 `my` 的一级简化调用（唯一前缀 / 自动缩写 / `[package].aliases`）；含中文等非 ASCII 字符的工具名只能全名调用。
  - 高危工具（如批量删除）可在 `my.toml` 设 `[bin.behavior].simplify = false`，禁用前缀与别名，强制全名调用。
- `[bin.behavior].simplify = false` 只影响 `my <输入>` 的简化解析；`bin\<tool>.exe` 与 `my run <全名>` 不受影响。

---

## 3. 资源定位（最重要）

### 3.1 规则

**只能用 `current_exe()` 或显式 cwd 定位资源。**

| 方式 | shim 模式 | 说明 |
|---|---|---|
| `current_exe().parent()` | ✅ 真实目录 | **推荐** |
| cwd 相对路径 | ✅ | 只在用户明确从工具目录调用时可靠 |
| `argv[0]` | ❌ | 调用方可任意改写 |
| 硬编码绝对路径 | ❌ | 迁移后断裂 |

### 3.2 为什么

- shim 模式下，真身的 `current_exe()` 是**真实 exe 路径**，同目录的
  `.json / .ini / .toml / .dll` 可正常读取。
- 若 my 对该工具用 `copy` 模式（不推荐），真身被复制到 `bin\`，同目录配置
  读不到；my 会在 `my sync` 时拒绝并告警。
- 若用 `symlink` 模式，Windows 上 `GetModuleFileNameW` 返回链接路径而非
  目标路径，同目录配置同样失效。**所以默认 shim。**

### 3.3 正确写法

**Rust**
```rust
use std::env;
use std::path::PathBuf;

let exe_dir: PathBuf = env::current_exe()?.parent().unwrap().to_path_buf();
let cfg = exe_dir.join("tree.ini");
```

**C++ (Windows)**
```cpp
#include <windows.h>
#include <shlwapi.h>
#pragma comment(lib, "shlwapi.lib")

wchar_t buf[MAX_PATH];
GetModuleFileNameW(NULL, buf, MAX_PATH);
PathRemoveFileSpecW(buf);          // buf 现在是 exe 所在目录
// 拼 buf + L"\\tree.ini"
```

**Python**
```python
from pathlib import Path
here = Path(__file__).resolve().parent
cfg = here / "config.json"
```

### 3.4 错误写法（避免）

```rust
// ❌ argv[0] 不可信
let exe = std::env::args().next().unwrap();
let cfg = Path::new(&exe).parent().unwrap().join("tree.ini");

// ❌ cwd 不可靠（用户可能从任意目录调用）
let cfg = Path::new("tree.ini");   // 读不到
```

---

## 4. 退出码与 stdio

- **exit code**：shim 透传真身的退出码。遵守 `0 = 成功`、`非 0 = 失败`。
  非 0 时请把可读错误打印到 stderr。
- **stdio（非 detach）**：`stdin / stdout / stderr` 全部透传，等同普通 CLI。
- **stdio（detach）**：全部 `Stdio::null()`（见 §6），**GUI 工具勿依赖 stdout**，
  日志自行落盘。
- **信号/中断**：Ctrl-C 会传给真身；请正常处理或让默认行为终止进程。

---

## 5. 环境变量与参数

- my 可在 `my.toml` 里配置 `[bin.env]`（注入环境变量）和 `[bin.args_prefix]`
  （固定前置参数），shim 会在 spawn 前应用。
- 工具**可以读**这些变量，但**不要假设它们一定存在**（用户可能直接用 `my run`
  或直调真身，路径不同）。
- 工具自身需要的配置优先从同目录文件读，环境变量作为覆盖项。

```toml
# my.toml 示例
[[bin]]
name = "tree"
kind = "exe"
path = "target/release/tree.exe"

  [bin.env]
  MY_TREE_COLOR = "auto"

  [bin.args_prefix]
  args_prefix = ["--color=auto"]
```

---

## 6. detach（GUI / 常驻工具）

`my.toml` 里 `[bin.behavior].detach = true` 时：

- shim `spawn` 后**不 wait**，立即 `exit(0)`；
- 子进程 stdio 全 `null`；
- Windows 加 `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`。

**适用**：GUI 应用、常驻后台服务、打开浏览器/编辑器的启动器。
**不适用**：任何需要在终端看输出的 CLI 工具。

**契约要求**：
- detach 工具启动后**不得依赖调用方终端存活**；
- 日志自行落盘（如 `%LOCALAPPDATA%\<tool>\log`）；
- 若工具是 CLI 但偶尔需要"启动后立刻返回"，拆成两个 bin，或由用户显式
  `start "" tool.exe`。

---

## 7. Python 工具

- `my.toml`：`[[bin]] kind = "python" path = "main.py"`。
- shim 解析 runner：`项目 my.toml [bin.python].runner` → 全局
  `config.toml [python].runner` → `auto`（顺序：`python → python3 → uv run`）。
- 实际执行：`<runner> <script> <args...>`；`runner = "uv"` 时为
  `uv run <script> <args...>`。
- 可选 `[bin.python].entry = "main"` → 走 `python -c "import main; main.main()"`，
  适合包结构脚本。

**契约要求**：
- 入口脚本须**从任意 cwd 可导入自身资源**：用 `Path(__file__).resolve().parent`，
  勿用 cwd、勿用 `sys.argv[0]` 推路径。
- 依赖管理交给外部（`uv` / `venv`），my 不托管；可在 `my.toml [extra]` 放
  `requires = [...]`，`my doctor` 只提示不自动装。
- 脚本请自带 shebang 无所谓（my 不靠 shebang 选解释器，靠 runner 解析链）。

**示例**
```python
# projects/mypy/main.py
from pathlib import Path
import json, sys

HERE = Path(__file__).resolve().parent

def main():
    cfg = json.loads((HERE / "config.json").read_text(encoding="utf-8"))
    print("loaded", cfg)

if __name__ == "__main__":
    main()
```

```toml
# projects/mypy/my.toml
[package]
name = "mypy"
keywords = ["py", "示例"]
description = "示例 Python 工具"

[[bin]]
name = "mypy"
kind = "python"
path = "main.py"

  [bin.python]
  runner = "auto"
```

---

## 8. 元数据 `my.toml`

最小可用：

```toml
[package]
name = "mytool"
description = "一句话说明"
keywords = ["关键词1", "keyword2"]

[[bin]]
name = "mytool"
kind = "exe"                 # 或 "python"
path = "mytool.exe"          # 相对项目根；kind=python 时为 .py
```

可选字段：

```toml
[package]
version = "0.1.0"
category = "misc"            # 可选，须存在于 _meta/categories.toml
# aliases 用于 `my <别名>` 直接调用（不参与搜索）；keywords 仍只用于搜索。
# 省略 aliases 时，全英文名按 _ / - / 空格 / 大写边界自动推导缩写（受全局 [resolve].auto_acronym 控制）；
# 显式写出 aliases 即完全以文件为准，[] 表示禁用自动推导（非法/冲突项静默忽略或告警，不阻断项目）。
aliases = ["mt", "mytool-docs"]

[bin.env]
KEY = "value"

[bin.args_prefix]
args_prefix = ["--flag"]

[bin.behavior]
detach = false               # GUI/常驻工具设 true
reserved = false             # 工具名与 my 保留字冲突时标 true
shadow = false               # 预留自述字段（my 不检查/不提示）
priority = 10                # 同名/别名冲突时高者胜出
simplify = true              # 高危工具设 false：禁用前缀/别名/缩写，强制全名调用
# mode = "shim"              # 可选: shim | symlink | copy；缺省取全局配置

[bin.python]
runner = "auto"              # auto | uv | python | python3 | 绝对路径
entry = "main"               # 可选

[build]
cmd = "cargo build --release"
cwd = "."

[extra]
# 自由字段，my 不解释
```

**keywords** 支持 TOML 分行数组，并可用 `my #关键词` 快速搜索：

```toml
keywords = [
  "tree",
  "dir",
  "目录",
  "树",
]
```

`my #xxx` 同时兼容分类过滤：`xxx` 可命中 `keywords / name / category / description` 文本，或按分类 id（含祖先）过滤。

---

## 9. 冲突与保留字

my 保留子命令集合：

```
sync, init-root, list, search, run, which, path, build, add, remove, link,
edit, init, init-categories, doctor, contract, backup, completion, help, version,
-h, --help, -V, --version
```

- 工具名 ∈ 保留字 → `my <tool>` 走 my 子命令；调用工具用 `my run <tool>`
  或 `bin\<tool>.exe`；在 `my.toml` 标 `[bin.behavior].reserved = true`。
- 工具名与系统命令同名（如 `tree`）→ `bin\` 在 PATH 前即覆盖；`my` 不阻止、
  不检查也不提示。`shadow` 仅作预留自述字段，由工具作者自定是否填写。
- 工具名 = `my` → 禁止。
- 多项目同名 → manifest 按 `priority`（默认 10）胜出；落败者仍可用
  `my run projects/x/<tool>` 全名调用。
- `[package].aliases` 冲突 → `my sync` 告警，仍按 `priority` 高者生效；别名只用于 `my <别名>` 直接调用，PATH 直调 shim 不参与简化/别名。

---

## 10. 示例

### 10.1 Rust CLI 工具

```
projects\rsdocs\
├── my.toml
├── Cargo.toml
├── index\            # 同目录资源
└── target\release\rsdocs.exe
```

```toml
[package]
name = "rsdocs"
description = "Rust 文档搜索"
category = "doc"
keywords = ["rust", "doc", "搜索"]

[[bin]]
name = "rsdocs"
kind = "exe"
path = "target/release/rsdocs.exe"
```

```rust
// main.rs
use std::{env, fs, path::PathBuf};

fn main() -> anyhow::Result<()> {
    let exe_dir = env::current_exe()?.parent().unwrap().to_path_buf();
    let index = exe_dir.join("index");          // ✅ 同目录资源
    assert!(index.exists());
    let args: Vec<String> = env::args().skip(1).collect();
    // ...
    Ok(())
}
```

### 10.2 GUI 工具（detach）

```toml
[[bin]]
name = "noteapp"
kind = "exe"
path = "noteapp.exe"

  [bin.behavior]
  detach = true
```

`noteapp` 启动后终端立即返回；日志写 `%LOCALAPPDATA%\noteapp\`。

### 10.3 Python 工具

见 §7 示例。

---

## 11. 自检清单

发布/接入前逐条确认：

- [ ] 资源定位用 `current_exe()` / `__file__`，**没用 `argv[0]`**
- [ ] 不依赖 cwd（从任意目录调用都能跑）
- [ ] 退出码 0/非 0 规范，错误走 stderr
- [ ] 工具名不是 `my`
- [ ] 工具名若 ∈ my 保留字，已标 `reserved = true` 并接受 `my run` 调用
- [ ] 工具名若与系统命令同名，可按需标 `shadow = true`（my 不强制检查）
- [ ] `my.toml` 的 `category`（若填）存在于 `categories.toml`
- [ ] `keywords` 填了便于搜索的词（中英混合）；需要 `my <别名>` 简化调用时按需填 `aliases`
- [ ] 高危工具已设 `[bin.behavior].simplify = false`（只允许全名调用）
- [ ] detach 工具：日志落盘、不依赖终端、stdio 不用于输出
- [ ] Python 工具：入口从任意 cwd 可导入自身资源；runner 设好
- [ ] 同目录配置（.json/.ini/.dll）放在 exe 旁，**未**用 copy 模式暴露
- [ ] `my sync` 后 `my which <tool>` 指向真实 exe，`<tool> --help` 正常
- [ ] `my doctor` 无与你工具相关的告警

---

*本文件由 `my contract` 生成。改动请改 my 源码里的模板，勿手改。*
````

## 14. Rust 实现要点

依赖：`clap`（CLI + 子命令）、`serde`/`serde_json`/`toml`、`walkdir`、`anyhow`、`directories`（可选，Windows 注册表 PATH 操作可用 `winreg`）。

- 入口：`current_exe().file_stem()` 分发（§4.1）；启动时 root 一致性检查。
- shim：只读 `shim_cache/<name>`，不解析 manifest.json。
- `my sync`：walkdir `projects/*/` → 探测/读 my.toml → 写 manifest + shim_cache → 建硬链接 → 冲突检测 → 校验 `bin/my.exe`。
- `my add`：默认外部引用写 `external_path`；`--copy` 复制 exe 到 `projects/<name>/` 并提示配置依赖。
- `my init`：探测当前目录，写内嵌类纲注释的 my.toml（含自动推导 aliases）。
- 输入简化：`resolve.rs` 负责全英文拆词/缩写推导、别名归一化、冲突消解（priority）与 `argv[1]` 逐级 fallback；`completion.rs` 输出 PowerShell 补全脚本。
- `my backup path`：Windows 读/写 `HKCU\Environment\Path`（`winreg` crate）。
- `my backup relocate`：重写 config 绝对路径 + 更新 root_hash + 重建 shim。
- 数值：`my list` ~3ms；shim 调用 ~5–8ms；`my sync` 100 项目 ~100ms。

## 15. 边缘情况

- 工具名与 `my` 冲突：保留 `my`，工具改名或拒绝。
- 多项目同名 exe：`priority` 高者胜；低者仍可 `my run projects/x/tool`。
- 工具名 ∈ 保留字：`my <tool>` 走 my 子命令；`my run <tool>` 或 `bin\<tool>.exe` 直调。
- 输入简化冲突：前缀多个工具命中 → 列候选并退出非 0；别名冲突按 `priority` 胜出并由 `my sync` 告警；单字母自动缩写只在唯一时生效。
- 含中文/非 ASCII 工具名：只能全名调用（不拆词、不缩写、不前缀、不别名）。
- 高危工具：`[bin.behavior].simplify = false` 时前缀/别名/缩写全部失效。
- 外部引用项目源路径失效：`my doctor` 报错，`my run` 提示「外部路径不存在，请重新 add 或改 copy」。
- `my.exe` 被工具覆盖：`my sync` 校验 `bin/my.exe` 存在且哈希未变。
- Unicode 路径：全链路 UTF-8；`walkdir` 处理 `\\?\` 长路径前缀；非 ASCII 路径在 relocate 时 warning。
- 权限：无需管理员；symlink 模式需开发者模式，`my doctor` 提示。
- root 被移动未 relocate：启动时 warning（不阻塞），`my backup check` 报错。

## 16. 实现顺序

1. 骨架 + `my init-root` + config/manifest 读写 + `my sync`（自动探测 + 自动生成 my.toml）
2. shim 分发 + shim_cache + `list/which/run/remove`
3. `my.toml` 解析 + `build` + 搜索/分类
4. python kind + detach
5. `my init` + `my add`（外部引用 / `--copy`）
6. `my backup path / relocate / check / wizard` + root 一致性 warning
7. `my doctor` + `my contract`
8. 进阶：env/args_prefix 生效、symlink/copy 模式、版本切换、跨平台 shell 细节
