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
