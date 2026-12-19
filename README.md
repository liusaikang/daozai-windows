# 基于岛仔 Daozai 的二次开发版

**面向开发者日常工作流的 Windows 桌面灵动岛**

这是我基于小唐的Token 和贡献者维护的「岛仔 Daozai」做的二次开发版。使用 **Rust** 和 **egui** 把常用信息放在桌面边缘。我沿用了这个交互，从自己的工作习惯出发，保留音乐、置物架和 AI 额度，加入了随手截图、资源监控和局域网扫码传文件。感谢原作者和贡献者。 [上游项目](https://github.com/Renly1994/xiaotang-daozai)


![收起的小岛，显示时间、截图按钮和资源指示](docs/images/readme/01-island.png)

点击岛体展开，在面板内滚动切换功能。截图按钮放在收起的小岛上，扫码传文件从展开面板里进入。

## 截图、贴图和文字识别

点击岛上的截图图标，在鼠标所在的显示器拖动框选。松开后可以把截图**贴在桌面上并保持置顶**、**存到置物架**，或用 Windows 本机 OCR **识别并复制文字**。看到报错时，可以先贴住画面，再回到编辑器继续查代码。

![截取示例终端输出，选区下方显示贴图、置物架和复制文字按钮](docs/images/readme/02-screenshot1.png)



![截取示例终端输出，选区下方显示贴图、置物架和复制文字按钮](docs/images/readme/02-screenshot.png)

## CPU、内存和 GPU

跑构建或启动本地服务时，可以从岛上的资源指示打开详情，查看 **CPU 和内存每 5 秒、GPU 每 10 秒**更新的读数。内存持续超过设定阈值时会变色提示。显示哪些指标、是否在岛上显示，以及提醒阈值，都可以在「设置 → 资源监控」调整。


![展开的资源监控面板，显示 CPU、内存和 GPU 使用率](docs/images/readme/03-resources.png)

## 手机扫码传文件

手机和电脑连到同一个局域网。展开小岛，切换到「扫码传文件」，点击「开始接收」。手机扫二维码，在浏览器里选图片或文件即可直传电脑。成功接收后，文件会保存到设置中的接收目录，置物架会自动加入文件记录。

电脑只在接收会话期间开启临时 HTTP 服务。传完可以点「停止接收」，也可以等它到时自动关闭。接收目录、开放时长和单文件大小上限都能设置。
![展开的扫码传文件面板，显示接收状态、倒计时和操作按钮](docs/images/readme/04-transfer1.png)

上传的文件会放到置物架里可直接拖拽发送，也可以打开接受目录查看文件

![展开的扫码传文件面板，显示接收状态、倒计时和操作按钮](docs/images/readme/04-transfer2.png)

## 文件置物架

把文件拖到灵动岛上自动放到置物架临时收集。截图和手机传来的文件也能汇到这里，回到聊天或编辑器时再一起拖出去。置物架保留文件路径，从架上移除条目会保留原文件。
![展开的文件置物架，列出示例日志、截图和压缩包](docs/images/readme/05-shelf.png)

## 音乐与歌词

在岛上播放、暂停、切歌和拖动进度。播放信息来自 Windows 媒体会话，歌曲匹配到歌词时可以在展开面板里查看。支持的播放器和歌曲会影响可用的控制与歌词。
![岛上的音乐面板，显示当前歌曲、封面、播放进度和控制按钮](docs/images/readme/06-music1.png)

展开面板效果

![岛上的音乐面板，显示当前歌曲、封面、播放进度和控制按钮](docs/images/readme/06-music2.png)

## AI 额度

把 Codex、DeepSeek 等工具的额度放到同一个面板，避免在工作中频繁切换应用。展开后可以切换账号查看详细额度或余额。DeepSeek 在收起的小岛上只显示图标，账户余额在详情页查看。额度数据取决于已连接的服务和账号。

![AI 额度、积分和余额示意，配图来自上游岛仔项目](docs/images/readme/07-ai-quota.webp)

*AI 额度示意图沿用上游岛仔的配图。*


## 毛玻璃快捷卡片

桌面上可以放分类快捷卡片。把 `.lnk`、`.url` 或 `.exe` 拖进卡片，点击图标即可打开。卡片背景会跟着当前壁纸变化，标题栏可以拖动位置，边缘可以调整大小，右上角可以折叠。右键可以新增、重命名或删除卡片，也可以移除卡片里的快捷方式。按住 Ctrl 再点标题也可以重命名。

在「设置 → 通用 → 桌面快捷卡片」里可以开关「毛玻璃快捷卡片」。

![桌面上的 Coding 和 Chat 毛玻璃快捷卡片](docs/images/readme/09-glass-cards-desktop.jpg)

![Coding 和 Chat 卡片的近景，背景随壁纸透出](docs/images/readme/09-glass-cards.png)

## 按自己的习惯配置

- **页面管理**可以开关、拖动排序功能页，也可以调整截图等组件在岛上的位置。
- **通用**可以修改产品名称。设定后，设置窗口、托盘提示和新开的扫码接收页会使用这个名字。
- **外观与位置**可以调整岛体造型、大小和停靠位置。


![页面管理中的岛上组件排列和功能开关](docs/images/readme/08-page-settings.png)

## 从源码构建

当前版本在 Windows 11 x64 上实测。构建需要 Rust stable 的 MSVC 工具链、Visual Studio 的 C++ 生成工具与 Windows SDK。以下命令在仓库根目录运行。

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc build --locked --release --features lite --bin daozai --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\daozai.exe
```

`lite` 是本 README 展示的构建配置。程序沿用上游的 Windows 单实例标识和默认数据目录 `%APPDATA%\Daozai`。如果同一台电脑也装了岛仔，体验前请先退出正在运行的岛仔。需要隔离本次体验的设置和文件记录时，可以在启动前设置 `DAOZAI_DATA_DIR`。

## 开源与致谢

项目的原创代码沿用 [MIT 许可证](LICENSE)，保留原版权声明。第三方依赖、图标、字体和品牌标识适用各自的许可。 [第三方声明](THIRD_PARTY_NOTICES.txt)

感谢小唐的Token 和岛仔项目贡献者，以及「悬浮云」皮肤作者啵。 [岛仔 Daozai](https://github.com/Renly1994/xiaotang-daozai) · [@hanhb123](https://github.com/hanhb123)
