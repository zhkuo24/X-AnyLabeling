# X-AnyLabeling 离线标注加密系统完整使用手册

> **适用版本**：X-AnyLabeling 安全加密版（`v4.0.0-beta.16+` / Release 标签 `secure-latest`）  
> **适用环境**：纯离线单机 / 医院内网 / 多医院多课题协同标注  
> **核心机制**：双槽位信封加密（Dual-Slot Envelope Encryption）+ 零密钥通用客户端 + Rust 原生安全内核

---

## 目录

1. [系统原理与核心角色](#1-系统原理与核心角色)
2. [文件类型与安全边界说明](#2-文件类型与安全边界说明)
3. [管理员操作手册（公司内网离线使用）](#3-管理员操作手册公司内网离线使用)
   - [3.1 首次初始化主密钥对](#31-首次初始化主密钥对)
   - [3.2 正式安全版客户端构建与发布](#32-正式安全版客户端构建与发布)
   - [3.3 为医院/项目签发授权文件（`.xlic`）](#33-为医院项目签发授权文件xlic)
   - [3.4 批量加密已有明文 `.json` 标注](#34-批量加密已有明文-json-标注)
   - [3.5 回收数据巡检与统一批量解密](#35-回收数据巡检与统一批量解密)
   - [3.6 主密钥轮换与多代密钥兼容](#36-主密钥轮换与多代密钥兼容)
4. [标注员 / 医生端使用手册（纯离线环境）](#4-标注员--医生端使用手册纯离线环境)
   - [4.1 下载与安装（Windows / macOS）](#41-下载与安装windows--macos)
   - [4.2 首次启动解锁授权](#42-首次启动解锁授权)
   - [4.3 日常标注、查看、修改与多机复核](#43-日常标注查看修改与多机复核)
   - [4.4 安全菜单功能（切换授权 / 封存交付 / 锁定注销）](#44-安全菜单功能切换授权--封存交付--锁定注销)
5. [常见报错与应急排查手册（FAQ）](#5-常见报错与应急排查手册faq)
6. [命令速查表](#6-命令速查表)

---

## 1. 系统原理与核心角色

本系统将**「软件分发」**、**「项目编辑权限」**与**「公司统一解密权限」**三者彻底分离：

```mermaid
flowchart LR
    subgraph Admin["公司内网离线机 (xal-admin)"]
        KEYS["主私钥 Master_SK<br/>签发私钥 Sign_SK<br/>(严格离线冷存)"]
        ISSUE["签发项目授权 *.xlic"]
        PREENC["可选: 预加密已有 *.json"]
        DEC["统一批量解密 -> 明文 *.json"]
    end

    subgraph Client["医院离线电脑 (通用安全加密版客户端)"]
        APP["安装包仅含公钥<br/>零任何解密私钥"]
        UNLOCK["拖入 *.xlic + 输入口令<br/>(本机凭据库记住, 后续免输)"]
        WORK["日常标注 / 查看 / 修改 / 复核"]
        SEAL["可选: 打包交付封存<br/>(剥离编辑槽, 本地不可再开)"]
    end

    XENC[("加密标注文件 *.xenc<br/>Slot1: 公司主公钥加密<br/>Slot2: 项目编辑密钥加密")]

    KEYS --> ISSUE --> UNLOCK
    APP --> UNLOCK --> WORK
    PREENC --> XENC
    WORK <--> XENC
    WORK --> SEAL --> XENC
    XENC --> DEC
    KEYS --> DEC
```

### 核心特点
* **客户端零解密密钥**：发布的 Windows `.exe` / macOS `.app` 只内置公司公钥，反编译安装包无法解开任何标注文件。
* **同一套软件全院通用**：新增医院或新课题**无需重新编译软件**，管理员 10 秒签发一份几 KB 的 `.xlic` 授权文件即可。
* **项目级物理隔离**：不同医院/项目的 `.xenc` 互相绝对打不开；同一项目内多名医生共享同一份 `.xlic` + 口令即可离线协作标注与复核。
* **公司永远一键通解**：无论数据来自哪家医院、是否封存、授权是否过期、甚至医院遗忘口令，公司内网只需**唯一一把主私钥 `master-2026.key`** 即可全部无损解密。
* **纯离线无感体验**：首次解锁勾选“本机记住”后，密钥受 Windows DPAPI / macOS Keychain 保护，后续重启自动解锁。

---

## 2. 文件类型与安全边界说明

### 2.1 文件清单与保密级别

| 文件 | 产生方 | 存放位置 | 保密级别 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `master-2026.key` | `xal-admin init` | **仅公司内网离线机 + 加密 U 盘备份** | **最高机密** | 统一解密主私钥，**绝不上云、绝不外发** |
| `sign-2026.key` | `xal-admin init` | **仅公司内网离线机 + 加密 U 盘备份** | **最高机密** | 签发 `.xlic` 的 Ed25519 私钥，**绝不上云、绝不外发** |
| `master-2026.pub` / `sign-2026.pub` | `xal-admin init` | 公司内网 / `packaging/public_keys.env` | 公开 | 仅公钥，无法解密或伪造授权 |
| `*.xlic` | `xal-admin issue` | 发给对应医院/课题组 | 项目受控 | 经签名和口令保护的项目授权包，需配合口令使用 |
| `*.xenc` | 客户端 / `xal-admin encrypt` | 与图像同目录（或输出目录） | 密文数据 | 加密后的标注文件（`XAL1` 二进制格式，AES-256-GCM + zlib） |
| 原始图像 / 视频 / DICOM | 医院 / 数据源 | 标注工作目录 | 业务原件 | **不加密**，保障渲染、播放与抽帧零损耗 |

### 2.2 加密内容与防旁路封堵清单
* **加密范围**：整份标注 JSON（所有形状坐标 `shapes`、标签名 `label`、属性 `attributes`、分组 `group_id`、描述 `description`、`flags`、审核状态 `checked` 以及可选 `imageData`），内存中压缩加密后原子写盘（`fsync + os.replace`），**磁盘任何时刻不出现明文临时文件**。
* **安全发行版自动封堵的明文旁路**：
  * 隐藏并拦截 GUI `Export` 菜单（全部 17 种导出格式）、`Train` 自动训练、`Save Crop`、`VQA`、`Chatbot`；
  * 命令行 `xanylabeling convert` / `train-worker` 子命令直接拒绝（退出码 `2`）；
  * 强制禁用 `Use System Clipboard`（仅允许软件进程内复制粘贴，绝不向系统剪贴板写入明文 JSON）并禁用 `Copy Coordinates`；
  * 文件弹窗预览屏蔽明文 `.json`，对 `.xenc` 仅显示脱敏元信息（项目 ID / 封存状态 / 复核状态 / 目标数）。

---

## 3. 管理员操作手册（公司内网离线使用）

> **本地已就绪路径参考**（如在本机运行）：
> * 管理工具：`/home/zk/Projects/06-anylabel/company_admin/xal-admin`
> * 密钥目录：`/home/zk/Projects/06-anylabel/company_admin/company_keys/`（位于 Git 仓库外）
> * 如需 Windows / macOS 版 `xal-admin`，请在 GitHub Actions 的 `Build Secure Encrypted Packages` 运行记录底部 **Artifacts** 中下载（不会出现在公开 Release 中）。

### 3.1 首次初始化主密钥对

> 整个公司只需执行 **1 次**（若已生成 `company_keys/`，**切勿加 `--force` 覆盖**，否则旧私钥丢失会导致历史数据无法解密！）。

```bash
xal-admin init \
  --out-dir ./company_keys \
  --master-kid master-2026 \
  --sign-kid sign-2026
```

执行后生成 4 个文件：
* `master-2026.key`、`sign-2026.key`（Unix 自动设为 `0600` 权限）—— **立刻离线双备份到加密 U 盘并妥善保管**；
* `master-2026.pub`、`sign-2026.pub` —— 用于 CI 构建和预加密。

### 3.2 正式安全版客户端构建与发布

推送到 `main` 分支后，GitHub Actions 工作流 `.github/workflows/secure-build.yml` 会自动完成：
1. Linux 端 Rust 密码学单测 + Python 安全回归测试；
2. Windows x64 + macOS arm64 正式生产构建（`--features production`）：
   * 优先读取 GitHub Secrets 中的 `XAL_MASTER_KID`、`XAL_MASTER_PK_B64`、`XAL_SIGN_KID`、`XAL_SIGN_PK_B64`；
   * 未配置 Secrets 时自动读取仓库中的 `packaging/public_keys.env`（仅含公钥）；
3. 自动冒烟验证（`version` 正常退出 0、`convert` 拦截退出 2）；
4. 自动发布到 GitHub Releases 滚动标签 **`secure-latest`**（仅上传客户端安装包与 `.sha256`，不上传 `xal-admin`）。

### 3.3 为医院/项目签发授权文件（`.xlic`）

每对接一家新医院或开启一个新课题时执行：

```bash
xal-admin issue \
  --sign-key ./company_keys/sign-2026.key \
  --master-kid master-2026 \
  --project hospA-ivus-2026Q4 \
  --org "XX医院心内科" \
  --expires 2027-12-31 \
  --out ./licenses/hospA-ivus-2026Q4.xlic
```

**常用参数说明**：
* `--project`：唯一项目编号（建议格式 `医院缩写-模态-批次`，如 `hospA-endo-2026Q4`），决定数据隔离边界；
* `--org`：机构名称，显示在客户端右下角状态栏；
* `--expires`：到期日期（`YYYY-MM-DD` 或 RFC3339 时间戳），过期后离线客户端将拒绝打开该授权；
* `--no-seal`（可选）：如不希望标注端使用“封存打包”功能，可加此参数禁用；
* 口令输入：默认交互式输入并二次确认（至少 8 位）；脚本自动化场景可用 `--passphrase-env ENV_NAME` 或 `--passphrase-stdin`。

**分发规范（双渠道分离）**：
1. 将 **通用安全加密版安装包**（来自 Release `secure-latest`）+ `hospA-ivus-2026Q4.xlic` 发给医院；
2. 将**项目口令**通过独立渠道（如电话 / 单独消息）告知负责人；
3. 管理员本地建议做好台账记录（`project_id`、发放医院、到期日）。

### 3.4 批量加密已有明文 `.json` 标注

支持将历史明文 `.json` 或 AI 预标注结果一键多线程批量加密为 `.xenc`，**强制输出到独立目录，不破坏原明文目录**，并自动跳过非 X-AnyLabeling 标注的普通配置 JSON。

#### 场景 A：发给医院复核/修改前预加密（医院可看可改，公司可统一解密）

```bash
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sign-pub ./company_keys/sign-2026.pub \
  --license ./licenses/hospA-ivus-2026Q4.xlic \
  --input ./existing_plain_dataset \
  --output ./ready_for_hospA \
  --copy-assets \
  --workers 8
```
* 运行时按提示输入该 `.xlic` 对应的项目口令；
* 输出目录 `./ready_for_hospA` 包含原图与对应的 `*.xenc`（零明文 `.json`），直接发给医院，医生导入该 `.xlic` 后即可查看并修改全部预标注。

#### 场景 B：历史明文数据直接封存归档（仅公司主私钥可解，无需 `.xlic` 与口令）

```bash
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sealed \
  --project legacy-archive-2025 \
  --input ./old_plain_dataset \
  --output ./archived_sealed_dataset \
  --copy-assets \
  --workers 8
```
* 仅需主公钥 `master-2026.pub`，生成的 `.xenc` 不含编辑槽，任何客户端均无法打开，仅公司主私钥 `master-2026.key` 可解密。

### 3.5 回收数据巡检与统一批量解密

数据回收后，无需知晓医院口令或 `.xlic`，无论文件是否封存、授权是否过期，均可直接巡检与解密：

```bash
# 1. 不解密快速巡检目录（查看归属项目、可编辑/已封存数量、已标注/已复核统计）
xal-admin inspect --input ./recycled_hospital_data

# 2. 多线程统一批量解密为标准 X-AnyLabeling 明文 JSON
xal-admin decrypt \
  --master-keys ./company_keys \
  --input ./recycled_hospital_data \
  --output ./decrypted_dataset \
  --copy-assets \
  --workers 8
```
* `--master-keys` 可指向单个 `.key` 文件，或整个密钥目录（自动按文件头 `master_kid` 匹配对应私钥）；
* 加 `--copy-assets` 会把原图/DICOM 等素材按原目录结构一并复制到 `./decrypted_dataset`，开箱即可用于模型训练或格式转换。

### 3.6 主密钥轮换与多代密钥兼容

如需定期更换新主密钥（例如来年启用 `master-2027`）：
1. 用 `xal-admin init --out-dir ./company_keys --master-kid master-2027 --sign-kid sign-2027` 生成新密钥对（与 `master-2026.key` 保存在同一目录）；
2. 将新公钥更新至 GitHub Secrets（或 `packaging/public_keys.env`）并重新编译发布新版客户端；
3. 统一解密时仍只需传入 `--master-keys ./company_keys`，`xal-admin decrypt` 会自动识别每个 `.xenc` 的 `master_kid`，无缝同时解密 `2026` 和 `2027` 两代数据。

---

## 4. 标注员 / 医生端使用手册（纯离线环境）

### 4.1 下载与安装（Windows / macOS）

从 Release 页面 **[secure-latest](https://github.com/zhkuo24/X-AnyLabeling/releases/tag/secure-latest)** 下载对应系统安装包：

* **Windows 64 位**：下载 `*-Windows-x64-CPU-Secure.exe`，双击直接运行（首次如弹出 SmartScreen 提示，点击「更多信息 → 仍要运行」）。
* **macOS（Apple Silicon M 系列芯片）**：
  1. 下载 `*-macOS-arm64-unsigned-Secure.zip` 并解压，将 `.app` 拖入「应用程序」；
  2. 首次打开如提示“无法验证开发者”，前往 **系统设置 → 隐私与安全性 → 仍要打开**（或在终端执行一次 `xattr -cr /Applications/X-AnyLabeling-*.app`）。

### 4.2 首次启动解锁授权

1. 双击启动软件，自动弹出 **「项目授权解锁」** 对话框；
2. 将管理员发来的 `*.xlic` 文件**直接拖入窗口**（或点击「浏览...」选择）；
3. 输入管理员告知的**项目口令**；
4. 保持勾选 **「在本机记住此授权（使用系统安全凭据库保护，下次启动免输口令）」**；
5. 点击 **「验证并解锁」** 进入主界面。

解锁成功后，主窗口右下角状态栏将常驻显示当前项目状态：
> `加密模式 | 项目: hospA-ivus-2026Q4 (XX医院心内科) | 有效期至: 2027-12-31`

### 4.3 日常标注、查看、修改与多机复核

* **日常打开与保存**：以后每次启动软件会自动解锁，无需重复输入口令。打开图像目录、导入视频或 DICOM 序列、画框/多边形/笔刷、保存、修改、复核（Check）、循环播放的操作与普通版完全一致。
* **文件格式**：磁盘上保存的标注文件后缀为 **`*.xenc`**（加密二进制文件），软件内随时可重新打开查看和修改；通过软件 `Upload` 菜单导入 YOLO / VOC / COCO 等标注时也会自动保存为 `.xenc`。
* **同项目多人复核**：同一医院或课题组内，医生 A 标完后将文件夹（含图像与 `*.xenc`）拷给医生 B；医生 B 的电脑只要导入了**同一份 `.xlic` + 口令**，即可直接打开审阅和修改。
* **DICOM / 视频重新抽帧**：重新导入同一 DICOM / 视频源时，已有的 `.xenc` 标注会自动保留不丢失。

### 4.4 安全菜单功能（切换授权 / 封存交付 / 锁定注销）

主菜单栏 **Security（安全）** 提供 3 项专用操作：

1. **切换项目授权...**
   * 当需要标注另一个项目的数据时，点击此项导入新项目的 `.xlic` 与口令即可无缝切换（若有未保存修改会先提示保存）。
2. **打包交付（封存加密标注）...**
   * 适用场景：任务全部完成准备拷回公司，且希望**交付副本在本地彻底锁死**。
   * 操作：选择源标注目录和另一个独立的交付输出目录，点击「开始封存打包」。
   * 效果：系统会为交付副本重新随机生成数据密钥并**剥离本地编辑槽**，生成后连本机也无法再打开，仅公司主私钥可统一解密；**原工作目录不会被改动**。
3. **锁定并清除本机授权**
   * 适用场景：在医院公用工作站标注完准备离场，不希望下一位使用电脑的人看到或修改本项目标注。
   * 效果：立即清空内存与本机凭据库（DPAPI / Keychain）中保存的授权，重置画布并退回解锁弹窗。

---

## 5. 常见报错与应急排查手册（FAQ）

| 现象 / 提示信息 | 原因 | 解决方法 |
| :--- | :--- | :--- |
| **「项目授权不匹配，无法打开该加密标注文件」** | 当前解锁的 `.xlic` 项目 ID 与目录内 `.xenc` 的归属项目不同 | 点击菜单 **Security → 切换项目授权**，导入提示中对应项目的 `.xlic` |
| **「该文件为已封存交付件，本地软件无法再次打开」** | 该文件经过“打包交付封存”或 `xal-admin encrypt --sealed` 处理，已剥离编辑槽 | 正常保护行为；如需继续修改请打开原工作目录，如需明文请交公司用 `xal-admin decrypt` 统一解密 |
| **「当前项目授权已过期」** | 当前日期超过了 `.xlic` 的 `expires_at` | 联系公司管理员签发新有效期的 `.xlic`（已标完的 `.xenc` 数据完全无损，公司仍可直接解密） |
| **「检测到系统时间异常回调」** | 本机系统时间被大幅向前修改超过 1 小时（防离线改时间绕过过期机制） | 将操作系统日期和时间校准为准确时间后重试 |
| **「项目授权口令错误」** | 口令输入有误（区分大小写、注意空格） | 核对口令后重新输入；若彻底忘记口令，已标好的 `.xenc` 不会丢失，公司主私钥仍可 100% 解密 |
| **「加密标注文件已损坏或被外部篡改」** | `.xenc` 文件拷贝不完整、存储介质损坏或被人手工修改过字节 | 从原始拷贝重新获取该 `.xenc` 文件 |
| **换电脑或重装系统后打不开？** | 新系统没有记住的授权会话 | 在新电脑安装加密版软件，重新导入原来的 `.xlic` 并输入口令即可无缝接续 |
| **为什么找不到导出 YOLO / COCO 按钮或无法复制 JSON？** | 安全加密版在编译期已主动封堵全部明文导出与系统剪贴板旁路 | 正常安全策略；所有格式转换与训练导出统一由公司内网解密后执行 |

---

## 6. 命令速查表

```bash
# 1. 初始化公司主密钥对（仅首次执行一次，私钥严禁外传）
xal-admin init --out-dir ./company_keys --master-kid master-2026 --sign-kid sign-2026

# 2. 为医院/项目签发 .xlic 授权文件
xal-admin issue \
  --sign-key ./company_keys/sign-2026.key \
  --master-kid master-2026 \
  --project hospA-2026Q4 \
  --org "XX医院" \
  --expires 2027-12-31 \
  --out ./licenses/hospA-2026Q4.xlic

# 3. 预加密已有明文 JSON 发给医院查看修改
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sign-pub ./company_keys/sign-2026.pub \
  --license ./licenses/hospA-2026Q4.xlic \
  --input ./plain_dir \
  --output ./hospA_encrypted_dir \
  --copy-assets --workers 8

# 4. 历史明文 JSON 直接封存归档（仅公司主私钥可解）
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sealed --project legacy-2025 \
  --input ./old_plain_dir \
  --output ./sealed_archive_dir \
  --copy-assets --workers 8

# 5. 免解密巡检加密标注目录
xal-admin inspect --input ./recycled_dir

# 6. 公司统一批量解密为标准明文 JSON
xal-admin decrypt \
  --master-keys ./company_keys \
  --input ./recycled_dir \
  --output ./decrypted_dir \
  --copy-assets --workers 8
```
