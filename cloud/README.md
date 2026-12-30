# SwiftLink 临时配对服务

Mac 0.7.0 和 Windows 0.2.0 起默认使用内置的 HTTPS 配对地址。用户无需申请账号、导入密钥或自行部署服务。旧版私有接口已停用，两端都需要升级。

## 配对过程

1. 共享端发送临时公钥，获得一次性六位连接码和独立的会话令牌。连接码 3 分钟过期。
2. 连接端提交连接码及自己的临时公钥。服务以原子操作接受一次加入请求并签发独立令牌。
3. 两端用 X25519 和 HKDF-SHA256 生成本次邀请的加密密钥。共享端通过 AES-GCM 封装邀请，连接端使用邀请内的临时密钥加密应答。服务保存临时公钥和密文，交付应答后清除密文。支持中继的会话保留令牌与重试状态最多 90 秒，其余立即删除。取消或过期同样会清除会话。
4. 用户通过可信渠道核对两端校验码，一致后由共享端确认。连接码用于找到会话，不能代替身份核对。WebRTC 优先 UDP 直连，STUN 用于发现网络地址。配对 Worker 不转发画面或键鼠操作。可选 TURN 转发加密数据。

## 运维

在 cloud 目录运行 npm ci 和 node test.mjs 测试配对流程。在项目根目录执行 bash cloud/setup.sh 部署到 wrangler.toml 指定的 Worker，部署需有 Cloudflare 账号及 Durable Object 权限。客户端地址位于 mac/Cloud.swift 和 windows/src/pair.rs。变更域名时应同步修改两端并重新打包。仅直连无需配置 TURN 密钥。

仅接受 POST /pair。请求体最大 48,000 字节。单个 IP 每分钟创建和加入各 8 次、请求总计 360 次。全局每分钟创建和加入各 60 次、请求总计 2,400 次。计数在 Durable Object 内存中，实例重启会重置。限流无法限制所有入口请求费用，需关注 Cloudflare 用量。旧版 /v1 不再提供服务。

## TURN

默认关闭。客户端和 Worker 均可独立升级。旧版、局域网绑定重连、未配置或未命中允许列表的会话保持直连。两端均支持中继时先尝试直连，约 12 秒仍未连接或提前失败时双方各自请求重试。双方到齐后，Worker 为每个角色最多签发一次临时凭证，再交换一组单独加密的中继 SDP。两端重建 WebRTC 连接，只使用 relay 候选。核对新连接的校验码并在共享端确认后才开始传屏。已建立的会话掉线需要重新配对。

### 上海自建 coturn

Mac 0.8.2 和 Windows 0.3.1 支持。至少一端必须是已登记的 Mac。仅在新建的上海 Ubuntu 实例运行 `install-coturn.sh`，从标准输入传入随机 32 字节的 64 位小写十六进制密钥。换地址时同步更新 coturn 配置、防火墙和 Worker 节点表。新装脚本中的 public 和监听端口需与部署目标一致。云防火墙及主机允许 UDP 3478 和 49160–49259。只允许转发到本机公网地址，因此需要验证两端同时中继时公网地址回流可达。UDP 完全被禁的网络无法使用此配置。

#### 发布与节点管理

在 `cloud/wrangler.toml` 的 `TURN_NODES` 配置各节点。每项需有唯一的 id、IPv4 host、UDP port、enabled 和 secret。secret 是 Wrangler Secret 的名称，不能填写密钥值。新增节点使用独立的 COTURN_SECRET_ 前缀密钥，例如 COTURN_SECRET_SH02。先在节点安装并验证 coturn，再通过 Wrangler 添加对应 Secret，最后启用节点，在 cloud 目录执行 `node test.mjs && node deploy.mjs`。列表为空或没有可用节点时保留直连。

Mac 0.8.4 和 Windows 0.3.3 起使用协议 v3。配对时随机选择一个已启用且配置有效的节点，双方申请中继后分别取得同一地址和各自的临时凭证。正在配对的节点被停用或地址变更时，停止签发该会话的凭证，重新配对可重新选择。已建立的会话不会自动迁移。尚未实现主动探活、按延迟选点或自动故障切换。

只有旧版默认上海节点使用 legacy=true。协议 v2 客户端自行确定地址，混合配对固定使用该节点。原节点停用或换址时取消 legacy 标记，旧版退回仅直连。更新客户端后无需分发 relay.json。

#### 设备与凭证

在可信 Mac 用户下运行 `node cloud/device.mjs`，在用户的 Library/Application Support/SwiftLink 中创建或复用仅当前用户可读写的 Ed25519 私钥。仅将输出的公钥设为 Worker Secret `TURN_DEVICE_KEY`，将服务器共享密钥设为 `COTURN_SECRET`，最后将 `TURN_ENABLED` 设为 1。自建模式不使用 IP 白名单。此配置只登记一个公钥，换公钥会取消原设备的新会话资格。私钥为本地文件，复制它可冒用设备，勿分发。

创建或加入时，Mac 对操作、连接码、临时公钥和时间戳签名。服务器校验 90 秒时差并拒绝重复授权。两端均未通过设备认证时仍可直连。运行 `SWIFTLINK_LIVE_RELAY=1 bash windows/tests/interop.sh` 可用合成画面双向测试生产配对及上海中继，会产生实际流量。

凭证有效一小时。自建模式不调用 Cloudflare TURN 计费接口，仍使用 Worker 做配对。到期释放实例前关闭签发并移除密钥。

### Cloudflare TURN 配置

1. 在同一个 Cloudflare 账号创建[专用 TURN key](https://developers.cloudflare.com/realtime/turn/generate-credentials/) 和仅含该账号 [Account Analytics 读取权限](https://developers.cloudflare.com/realtime/turn/analytics/) 的 API token。不要将密钥打包到客户端。
2. 在 cloud 目录运行 `node test.mjs` 和 `node deploy.mjs --dry-run`。确认发布目标后用 `node deploy.mjs` 发布 Worker，初始仍为直连。逐项执行 `npx wrangler secret put 名称`，从提示输入值。最后开启开关。不要把凭证写入仓库、命令行参数或日志。

| Worker secret | 值 |
| --- | --- |
| TURN_ACCOUNT_ID | 32 位十六进制 Cloudflare 账号 ID |
| TURN_ANALYTICS_TOKEN | 该账号的分析只读 token |
| TURN_KEY_ID | TURN key 的 uid |
| TURN_KEY_API_TOKEN | 对应的完整 secret |
| TURN_ALLOWED_IPS | 逗号分隔的可信出口公网 IP，精确匹配。创建或加入时至少一端的 HTTPS 来源 IP 必须命中。动态出口需更新，共享出口上的其他用户也可能命中 |
| TURN_ENABLED | 最后设为 1。设为 0 停止新签发 |

3. 用两个已升级客户端在不同网络配对，检查双方显示的路径、校验码和视频。Mac 尝试 TURN UDP 3478、443 和 TLS 443，Windows 使用 UDP 3478、443。检查 Cloudflare TURN Analytics。必须用真实网络单独验证，回环自测不覆盖生产凭证、路由或计费。

### 费用与停用

每次签发前查询账号当月（UTC）TURN 出站用量。达到 800 GB（十进制）、查询出错或配置缺失时不再签发。签发请求额外限每 IP 每分钟 6 次，全局每分钟 20 次。凭证一小时有效，暂不自动续期，长连接可能需要重新配对。关闭开关不会撤销已发出的凭证，紧急停用应在 Cloudflare 撤销专用 TURN key。

这是预警余量，无法保证零费用。统计可能延迟，已有凭证仍可消耗流量，SFU 等产品可能共享免费额度，当前阈值只统计 TURN。请核对[实时价格](https://developers.cloudflare.com/realtime/pricing/)和账单，用量告警不能自动暂停服务。
