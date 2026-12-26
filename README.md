# my 工具箱管理器

日常小工具（Rust / Python / C++ CLI 与 GUI）集中到一个可 PATH 直调、可整文件夹迁移、可搜索分类的工具箱。

简单说，就是 `my` head 进行管理 和 调用工具（类似 `cargo`,`uv` 的管理），，比如编写 `mytool.exe` → `my add [--copy]` → 会复制到 `my` 所在的 `projects\`子目录， → 之后 `cmd` 执行 `my mytool` 即可调用工具

### feature 功能

- 支持**搜索**: `my search <keyword>` 或 `my #<keyword>`(cmd 可用)
- 支持**简化输入**: **命令首字母**(按分词)，alias 别名
- 支持一级调用(工具名非保留字)：`my tree` 等价 `my run tree`


### common scenario（常见场景）

- 备份 `my 项目文件` → 到新 PC
    - 执行 双击 `bin\my.exe` → `my backup [wizard]` → 进入交互，，或者 直接 `my backup relocate` 重新适配 root 和 `my backup path` 重新将 `bin` 加入 `PATH`
- 实施新的 `my 项目文件`
    - 双击开发好的 `my.exe` → 进入 `cmd` → 输入`my init-root root C:\xx\` → 初始化(自动复制 my.exe 到 `bin\`)
    - 进入`C：\xx\bin` 双击 `my.exe`（或打开 该目录为cwd 的cmd） → 输入 `my.exe backup [path]` 进入交互，或 直接加`path`
- add 工具
    - copy 手动复制工具项目 到 `C：\xx\projects` 
    - 或用 `my add <--copy>` (需要 项目所在原有 `my.toml` 没有的话，在原项目所在 先执行`my init`)
    - 执行 `my sync` 来同步(复制过来的工具项目在`\projects`，也会自动生成 `my.toml`)
- 修改 update `my.toml`
    - 执行 `my sync` 来同步
- 简化输入设置
    - 手动设置 别名，通过 `[package].aliases = ["alias"]`
    - 要关闭该功能(e.g. （敏感操作）删除等操作的工具)，设置 `[bin.behavior].simplify = false`
- 关键词搜索
    - 主要修改 `[package].keywords = ["keyword"]`
- 设置 tool 的环境变量 和 前置参数
    - 主要修改 `[bin.env]` 和 `[bin.args_prefix]`

### 参考布局

- 假设项目 root 在 `C:\my\`
- `rsdocs` 和 `tree` 是例子工具
- `bin\` → 需要加入 `PATH` 路径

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

## 命令集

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

### 注意点

- 目前仅支持 windows
- 工具 默认采用 `shim`模式 → copy to `bin\`, 显示和 my.exe 同size 的 exe，实际是 硬链接版本(可以通过 `fsutil hardlink list "C:\my\bin\my.exe` 确认)
- python runner = "auto" 解析顺序：python → python3 → uv run。
- `my.toml` 的内容，可以参考 [my sample 文件](./docs/my.toml)
更详细信息，参考 `SPEC.md`