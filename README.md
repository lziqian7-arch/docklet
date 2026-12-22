# Docklet（桌面集合）

Windows 11 原生感桌面集合卡片工具 —— 把桌面上散落的程序、快捷方式、文件夹与网址收进简洁的玻璃卡片：每张卡片左边展示最常用的两个程序，第三格为「全部」（超过 2 项时呈 2×2 缩略图矩阵），悬停或点击即可展开完整网格。

基于 **Tauri 2 + React 19 + TypeScript + Rust (`windows 0.62`)** 构建。

---

## 核心特性

- **原生桌面层级（Native Desktop Band）**
  - 卡片通过 Win32 锚定在桌面宿主（`Progman` / `WorkerW` + `SHELLDLL_DefView`）之上、**严格低于所有普通应用窗口**，非 `HWND_TOPMOST`。
  - 由 Windows DWM 原生硬件合成遮挡：拖动应用窗口经过卡片完全流畅，未遮挡卡片不会凭空消失，`Win+D` 显示桌面自动保持层级，兼容动态壁纸。
- **240 Hz 独立预热面板窗口（零 Swapchain 重建）**
  - 卡片窗口尺寸固定，展开面板与添加框使用启动时预热的隐藏 `panel` 窗口（`SWP_NOSIZE` 平移 + `SW_SHOWNOACTIVATE`），配合 `decoding="sync"` 同步图标解码与纯 GPU `transform/opacity` 方向性动画，杜绝打开闪烁与掉帧。
  - 禁用 DWM 显示/隐藏过渡动画与 Chromium 遮挡/后台限速，高精度定时器按需采样（活跃 `4 ms` ≈ 250 Hz / 空闲 `8 ms`）。
- **多屏与混合 DPI 原生支持**
  - 通过 `EnumDisplayMonitors` + `GetDpiForMonitor` 枚举每块显示器的物理工作区与独立 DPI。
  - 支持在主副屏之间（含 `150% ↔ 200%` 混合缩放）自由拖动、自动跨接缝适应目标屏缩放与工作区、8px 磁吸对齐，并监听 `monitors-changed` 热插拔。
- **快捷方式私有托管与自愈**
  - 拖入或添加的 `.lnk` / `.url` 会自动备份至 `%APPDATA%\DockletDesktopFolders\shortcuts\`，清理原桌面快捷方式也不影响图标与启动；失效目标会自动显示红色 `!` 角标并提供一键「清理失效项」。
  - 启动时通过原生 Shell COM 提取高清图标（无快捷方式箭头角标）。
- **单实例保护与 Win11 原生体验**
  - 内核互斥量 `v2` 单实例保护（重复启动自动唤醒设置窗口并接管旧版进程），低完整性受限目录启动自动弹窗提示。
  - 深色 Win11 原生标题栏与圆角设置页，支持实时调整透明度、圆角、图标尺寸、展开列数、悬停延迟与一键整理排版。

---

## 下载与安装

前往 [Releases 页面](https://github.com/lziqian7-arch/docklet/releases) 下载最新版本：

- **安装包（推荐）**：`Docklet_0.1.0_x64-setup.exe`（NSIS，默认安装至当前用户目录）
- **便携版**：`Docklet_0.1.0_x64-portable.zip`（解压即用）

> **注意**：请勿将便携版解压或安装到 Windows **低完整性（Low Mandatory Level）**目录中，否则 WebView2 运行时会被系统安全边界阻止写入数据。程序启动时会自动检测并提示。

系统要求：Windows 10 / 11 (x64)，内置 WebView2 运行时（Windows 11 自带）。

---

## 使用说明

- **展开 / 收起**：鼠标悬停在卡片上或点击卡片 /「全部」格展开；移开或点击外部收起。
- **启动程序**：点击卡片或展开面板中的图标。
- **拖动与排版**：按住卡片空白或前两个图标区域拖动即可自由移动（支持跨副屏与 8px 磁吸）；托盘菜单或设置页支持「一键整理排版」。
- **重命名集合**：双击卡片下方名称，或双击展开面板标题 / 点击 `✎` 图标直接内联重命名（支持中文输入法组合键）。
- **添加程序**：
  - 直接从资源管理器拖入 `.exe` / `.lnk` / 文件夹到卡片；
  - 或点空位 / 展开面板中的 `+ 添加`，支持原生多选文件对话框、拖拽、粘贴路径。
- **移除与排序**：在展开面板中拖动图标可调整顺序；点击右上角 `×` 移出集合（不删除原文件、不卸载程序）。
- **设置与自启**：左键点击系统托盘图标打开设置页，支持开关「开机自动启动」（重装或迁移位置后自动校准路径）与「在桌面上预览（30 秒）」。

---

## 对系统的改动（隐私与透明说明）

| 项目 | 位置 | 说明 |
| --- | --- | --- |
| 配置文件 | `%APPDATA%\DockletDesktopFolders\config.json` | 集合、程序路径、位置、类别与外观参数 |
| 快捷方式托管 | `%APPDATA%\DockletDesktopFolders\shortcuts\` | `.lnk` / `.url` 的私有副本，防原桌面图标删除后失效 |
| 运行日志 | `%APPDATA%\DockletDesktopFolders\docklet.log` | 超过 512 KB 自动轮转备份为 `docklet.log.1` |
| 开机自启（可选） | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\DockletDesktopFolders` | 仅在开启时写入，关闭即删除 |

不替换 Explorer、不注入任何进程、不修改壁纸与系统桌面图标布局、不联网上报任何数据。

---

## 从源码构建

环境要求：
- Node.js 20+
- Rust stable（MSVC 工具链）
- Windows 10/11（WebView2 运行时）

```bash
npm install
npm run build                        # 构建前端 → dist/
npm run tauri build -- --bundles nsis  # 编译 Release exe 并生成 NSIS 安装包
```

产物位于：
- `src-tauri/target/release/docklet-app.exe`
- `src-tauri/target/release/bundle/nsis/桌面集合_0.1.0_x64-setup.exe`

---

## 目录结构

```text
docklet-app/
├── src/
│   ├── App.tsx                 # 多角色入口、跨屏纯物理拖拽与卡片渲染
│   ├── layout.ts               # 多屏工作区、接缝约束与面板定位纯函数
│   ├── api.ts                  # MessageChannel 微任务队列与零延迟几何 IPC
│   ├── iconStore.ts            # 图标批请求与内存缓存
│   ├── styles.css              # GPU 合成动画与 Win11 视觉样式
│   └── components/             # FolderCard / PanelHost / ExpandedPanel / AddPicker / Manager
└── src-tauri/src/
    ├── lib.rs                  # Tauri 状态、窗口编排、预热面板与 250Hz 指针线程
    ├── window_layer.rs         # 原生桌面层 Z 序、高精度定时器、多屏 DPI 枚举与 DWM 控制
    ├── drop_target.rs          # 原生 OLE IDropTarget 拖放与高亮兜底
    ├── icons.rs                # 专用 STA 线程高清 Shell 图标提取
    ├── store.rs                # 原子 JSON 持久化、快捷方式私有托管与自愈
    ├── autostart.rs            # HKCU Run 注册表自启管理与路径自动校准
    ├── single_instance.rs      # v2 内核互斥量单实例保护与旧版接管
    └── shell.rs                # ShellExecute 启动与原生 IFileOpenDialog 多选对话框
```

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
