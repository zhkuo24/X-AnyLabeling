# 离线标注加密方案使用与管理员指南

本仓库内置了一套面向**纯离线环境**的双槽位信封加密方案（Dual-Slot Envelope Encryption）：

- **标注落盘密文（`*.xenc`）**：采用 `AES-256-GCM + zlib + Header AAD`，支持原子写盘与大目录秒开。
- **零密钥通用客户端**：发布的加密版 `.exe`/`.app` 仅内置公司公钥，不含任何解密私钥。
- **项目级隔离（`*.xlic`）**：管理员为每个医院/课题签发独立授权包（Ed25519 签名 + Argon2id 口令保护），同项目内可自由查看、修改、复核，跨项目无法互开。
- **公司统一批量解密**：所有 `.xenc` 均含公司主公钥封装的 Master Slot，回收后无论是否封存、是否过期、是否遗忘项目口令，公司内网只需一把主私钥 `Master_SK` 即可一键全部解密。
- **可选交付封存（Seal）**：客户端菜单「安全 → 打包交付（封存加密标注）」可将标注目录重新生成 DEK 并剥离本地编辑槽，生成本地再也无法打开的纯公钥交付包。

---

## 1. 公司首次初始化（内网离线机执行一次）

使用 CI 构建产物或本地编译得到的 `xal-admin` 工具：

```bash
cargo build --release --manifest-path rust/Cargo.toml -p xal-admin
./rust/target/release/xal-admin init \
  --out-dir ./company_keys \
  --master-kid master-2026 \
  --sign-kid sign-2026
```

生成的 4 个文件中：
- `master-2026.key`、`sign-2026.key`：**绝对机密，仅保存于公司内网离线机与加密备份介质，严禁上传 GitHub 或分发！**
- 控制台输出的 4 个公钥环境变量可安全配置到 GitHub Actions Secrets（`Settings → Secrets and variables → Actions`）：
  - `XAL_MASTER_KID`
  - `XAL_MASTER_PK_B64`
  - `XAL_SIGN_KID`
  - `XAL_SIGN_PK_B64`

配置好上述 4 个 Secrets 后，触发 `Build Secure Encrypted Packages` 工作流即可自动产出正式生产公钥签名的 Windows / macOS 安全安装包。

---

## 2. 为医院 / 课题签发项目授权包（`*.xlic`）

```bash
xal-admin issue \
  --sign-key ./company_keys/sign-2026.key \
  --master-kid master-2026 \
  --project hospA-ivus-2026Q4 \
  --org "XX医院心内科" \
  --expires 2027-06-30 \
  --out ./licenses/hospA-ivus-2026Q4.xlic
```

将**通用加密版软件** + `hospA-ivus-2026Q4.xlic` 发给医院，并通过独立渠道告知项目口令。医生首次启动软件导入 `.xlic` 并输入口令（勾选“本机记住”）后，日常打开、查看、修改、复核均完全无感。

---

## 3. 批量加密已有明文标注（`*.json` → `*.xenc`）

### 场景 A：发给医院复核/修改前预加密（医院可看可改，公司可统一解密）

```bash
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sign-pub ./company_keys/sign-2026.pub \
  --license ./licenses/hospA-ivus-2026Q4.xlic \
  --input ./existing_json_dir \
  --output ./ready_for_hospital_dir \
  --copy-assets \
  --workers 8
```

### 场景 B：历史明文数据直接封存归档（仅公司主私钥可解，无需 `.xlic`）

```bash
xal-admin encrypt \
  --master-pub ./company_keys/master-2026.pub \
  --sealed \
  --project legacy-archive-2025 \
  --input ./old_json_dir \
  --output ./archived_sealed_dir \
  --copy-assets \
  --workers 8
```

*(会自动跳过非 X-AnyLabeling 标注的普通配置 JSON，并保持目录结构原子写入，不修改原输入目录。)*

---

## 4. 公司回收数据统一批量解密

```bash
# 巡检目录（不解密，仅查看归属项目与封存统计）
xal-admin inspect --input ./recycled_hospital_data

# 一键统一解密为标准 X-AnyLabeling JSON（可选 --copy-assets 同步复制图像）
xal-admin decrypt \
  --master-keys ./company_keys \
  --input ./recycled_hospital_data \
  --output ./decrypted_dataset \
  --copy-assets \
  --workers 8
```
