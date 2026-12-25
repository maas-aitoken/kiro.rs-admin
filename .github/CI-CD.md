# kiro-rs CI/CD 操作说明

## 概览

主仓库是 `maas-aitoken/kiro.rs-admin`，只有 `master` 一个分支。目前只启用一个工作流：

| 工作流 | 文件 | 触发条件 | 运行位置 |
|---|---|---|---|
| Build & push image (Harbor) | `.github/workflows/build-push-harbor.yml` | master 推送、`release-*` tag、手动触发 | 东京自托管 runner `tokyo-builder-kiro` |

它会构建 Docker 镜像，推送到 Harbor：`registry.intsig.net/noc_maas/kiro-rs`。

这条流水线不做 PR 检查，也不做自动部署。合并前请自己在本地验证，部署需要到机器上手动操作（见下文）。

## 触发条件和镜像标签

触发条件写在 `.github/workflows/build-push-harbor.yml` 的 `on:` 里，一共三种：

| 触发方式 | 条件 | 产出的镜像标签 | 用途 |
|---|---|---|---|
| 推送到 master | 包括 PR 合并。如果这次推送改动的文件全部在下面的忽略列表里，则不触发 | `master-<12 位 commit SHA>`、`master-latest` | 测试环境 |
| 推送 `release-*` tag | 推送到主仓库就触发，忽略列表对 tag 不起作用。tag 不在 master 的提交上时，构建会启动，但随后失败 | `release-x.y.z`、`prod-latest` | 生产环境 |
| 手动触发 | 在 Actions 页面点 Run workflow，可以选任意分支 | `<分支名>-<12 位 SHA>`、`<分支名>-latest` | 临时验证 |

忽略列表：`**.md`、`docs/**`、`.gitignore`、`.gitattributes`、`LICENSE`、`config.example.json`、`.vscode/**`、`.idea/**`。只要这次推送里有一个文件不在列表中，就会触发构建。比如同时改了 `README.md` 和 `src/main.rs`，就会构建。

以下情况**不会**触发构建：

- 开 PR、往 PR 里推送新提交
- 推送到 master 以外的分支
- `v*` 开头的 tag
- 推送到个人 fork 的任何内容

master 上连续推送时，新的构建会取消还在进行中的旧构建。`release-*` tag 的构建不会被取消。

`master-latest` 和 `prod-latest` 每次构建都会被覆盖。部署时建议写死具体的标签（`master-<sha>` 或 `release-x.y.z`），这样回滚时把标签改回上一个版本就行。

## 日常开发

1. 在自己的 fork 上建分支开发。
2. 提 PR 之前先在本地跑一遍检查，因为 PR 上没有自动检查：
   ```bash
   cargo test
   cd admin-ui && bun install && bun run build
   ```
3. 向 `maas-aitoken/kiro.rs-admin` 的 `master` 提 PR。
4. PR 合并后自动开始构建，不需要任何额外操作。到仓库的 Actions 页面查看结果，构建成功后，Summary 里会列出镜像标签和 digest。

只改文档类文件的提交不会触发构建，具体规则见上面的"触发条件和镜像标签"。

## 发布生产版本

在 master 的某个提交上打 `release-` 开头的 tag，推送到**主仓库**。

注意：本地的 `origin` 一般指向自己的 fork，tag 推到 fork 上不会触发构建。

```bash
git fetch https://github.com/maas-aitoken/kiro.rs-admin.git master
git tag release-1.0.0 FETCH_HEAD
git push https://github.com/maas-aitoken/kiro.rs-admin.git release-1.0.0
```

也可以在网页上操作：主仓库 → Releases → Draft a new release → 新建 tag `release-1.0.0`，Target 选 `master`。

规则：

- tag 名必须匹配 `release-[A-Za-z0-9_.-]+`，比如 `release-1.0.0`。
- tag 指向的提交必须在 master 上，否则构建会直接失败。
- 以 `v` 开头的 tag 不会触发任何构建，原来负责这类 tag 的 `release.yaml` 已经禁用。

## 手动重新构建

主仓库 → Actions → Build & push image (Harbor) → Run workflow，选好分支后运行。

## 构建耗时

东京 runner 是 2 核 8 GB 的机器，耗时几乎全在 Rust 编译上。`Dockerfile` 把依赖的编译单独放在一层，所以构建分两种情况：

| 情况 | 耗时 |
|---|---|
| 依赖层没有缓存：改了 `Cargo.toml` 或 `Cargo.lock`，或者缓存被清理了 | 约 21 分钟，其中编译 374 个依赖占了绝大部分 |
| 依赖层有缓存：只改了 `src` 等代码 | 只编译 kiro-rs 本身再做链接，明显更短 |

依赖层存在这台机器的 Docker 构建缓存里，会被以下两项清理掉：

- 每天 04:17 的 `/usr/local/bin/runner-cleanup.sh` 会执行 `docker builder prune --filter until=168h`，删掉 7 天没用过的构建缓存。所以超过 7 天没有构建的话，下一次又要约 21 分钟。
- `/etc/docker/daemon.json` 里的 `builder.gc.defaultKeepStorage = 20GB` 限制了构建缓存的总量，超出时会先删掉最久没用的部分。

这两项都是机器上的配置，不在仓库里。

## 部署（目前需要手动操作）

`docker-compose.yml` 通过环境变量 `KIRO_RS_IMAGE` 指定镜像。在每台机器的部署目录下执行：

```bash
# Harbor 项目如果是私有的，第一次需要先登录
docker login registry.intsig.net

KIRO_RS_IMAGE=registry.intsig.net/noc_maas/kiro-rs:release-1.0.0 docker compose pull
KIRO_RS_IMAGE=registry.intsig.net/noc_maas/kiro-rs:release-1.0.0 docker compose up -d
```

也可以把 `KIRO_RS_IMAGE=...` 写进部署目录下的 `.env` 文件，这样就不用每次在命令前面带上。

部署前请确认机器上 `config.json` 的 `updateAutoApply` 是关闭的。内置的在线更新写死了从上游 `ZyphrZero/kiro.rs` 拉取，开着的话，服务每天会被上游的二进制覆盖掉。

## 基础设施

| 项目 | 内容 |
|---|---|
| runner | `tokyo-builder-kiro`，标签 `self-hosted, Linux, X64, overseas` |
| 安装目录 | 东京机器 `ip-10-4-0-129` 上的 `/home/gh-runner/actions-runner-kiro` |
| Harbor 账号 | `robot$noc_maas_robot`，密码存在仓库 secret `HARBOR_PASSWORD` 中 |

同一台机器上还有一个 new-api 的 runner `tokyo-builder-1`，安装在 `/home/gh-runner/actions-runner`。两个 runner 是独立的服务，共用同一个 Docker。**不要在其中一个目录里重新运行 `config.sh`**，那样会解除原来的注册，对应仓库的构建就会停掉。

runner 服务管理（在安装目录下执行）：

```bash
cd /home/gh-runner/actions-runner-kiro
./svc.sh status
./svc.sh stop
./svc.sh start
```

## 已禁用的工作流

下面这些工作流的文件还在仓库里，只是禁用了，和 new-api 的做法一致：

| 工作流 | 文件 | 作用 |
|---|---|---|
| CI | `ci.yml` | PR 检查：cargo fmt / clippy / test，以及 admin-ui 构建 |
| Build Artifacts | `build.yaml` | master 推送时构建 7 个平台的二进制 |
| Release | `release.yaml` | `v*` tag 时发布 GitHub Release，并推送 Docker Hub |

需要时可以重新启用：

```bash
gh workflow enable CI -R maas-aitoken/kiro.rs-admin
```

启用 CI 之前要注意，现有代码有 37 个文件不符合 rustfmt 格式，格式检查会失败。要么先在本地跑一次 `cargo fmt` 并提交，要么把 `ci.yml` 里的 fmt 检查去掉。

## 安全规则

- `build-push-harbor.yml` **不能加 `pull_request` 触发**。仓库是公开的，加了以后，任何人的 fork PR 都能在东京机器上执行代码。
- 仓库设置里的 fork PR 审批（Settings → Actions → General）要保持 "Require approval for all external contributors"。

## 常见问题

| 现象 | 原因和处理 |
|---|---|
| 构建一直处于 Queued 状态 | runner 离线。到仓库 Settings → Actions → Runners 查看状态，或者到东京机器上运行 `./svc.sh status` |
| `does not point at a commit on master` | tag 打在了不属于 master 的提交上。删掉这个 tag，在 master 的提交上重新打 |
| `is not a valid image tag` | tag 名里有不允许的字符，只能使用字母、数字和 `_.-` |
| Harbor 登录失败 | 检查仓库 secret `HARBOR_PASSWORD` 是否正确，以及机器人账号在 `noc_maas` 项目下是否有 push 权限 |
| 构建要 20 多分钟 | 依赖层没有缓存，见上面的"构建耗时"，属于正常情况 |
| 构建超时（60 分钟） | 没有缓存的构建一般约 21 分钟，超时说明机器比平时慢，比如 new-api 同时在构建、两边抢 CPU。到机器上用 `top` 看一下负载，等空闲后重新运行 |
| 合并后没有触发构建 | 这次提交只改了忽略列表里的文件，这是预期行为。需要构建的话可以手动触发 |
