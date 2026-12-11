# macOS 菜单栏图标做法调研

调研日期：2026-12-11。本文只记录调研结论，不改动应用源码。

## 结论先行

**推荐给 Go for Buddy 的默认做法：**

- 菜单栏按钮本身用 `NSStatusItem.squareLength`，让 AppKit 按 menu bar 的实际厚度分配方形区域；可见 glyph 目标尺寸约 **16x16 pt**。如果设计稿需要一个固定画布，可以用 **24x24 pt** 画布、居中放 **16x16 pt** glyph，等效于每边约 4 pt 留白；如果直接生成 `NSImage`，更常见的工程做法是 **16x16 pt** 图像画布（@1x 16px、@2x 32px、@3x 48px），让 `NSStatusBarButton` 自带布局留白。关键是可见 mark 约 16 pt，不是把 24x24 或完整 app icon 全部填满。
- glyph 线性占比建议约 **87.5%-100% of a 16 pt asset canvas**（约 14-16 pt），并按视觉重量微调。Apple 没有为 menu bar extra 发布固定覆盖率或固定 padding；它的图标指导只要求必要时用少量 padding 做 optical alignment。见 [Apple HIG: Icons](https://developer.apple.com/design/human-interface-guidelines/icons)。
- 默认使用 **template image**：源图只用黑色和透明色，`NSImage.isTemplate = true`，由系统在浅色、深色、选中和 disabled 状态下着色。Apple 明确说 menu bar extra 的 icon/symbol 用 black-and-clear 定义形状，系统会套用颜色以适配明暗 menu bar 和选中状态；`NSImage.isTemplate` 也规定 template 图只应包含 black/clear，可用 alpha 调整黑色内容不透明度。见 [Apple HIG: The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar#Menu-bar-extras) 和 [NSImage.isTemplate](https://developer.apple.com/documentation/appkit/nsimage/isTemplate)。
- 停止/异常状态优先用 `NSStatusBarButton.appearsDisabled = true` 或换一个同样单色的 glyph，而不是把彩色 app icon 降为 40% 透明度。Apple 对该属性的描述就是“status bar icon 呈 disabled/off 外观但仍可交互”。见 [NSStatusBarButton.appearsDisabled](https://developer.apple.com/documentation/appkit/nsstatusbarbutton/appearsdisabled)。
- 彩色 logo 只应作为刻意例外（例如品牌识别强烈且已验证明暗模式），不应默认把完整 app icon 缩小后放进 menu bar。本机 WorkBuddy、ChatGPT、OneDrive 的 status icon 都是 black/clear 素材；Clash Verge 和 iTerm 也带有 template 相关能力，但各自仍有品牌化或非纯黑实现，说明彩色并非不存在，只是不是最稳妥的默认。

一句话：**方形 status item + 约 16 pt 单色 glyph + template rendering**。Apple 没给出“glyph 必须几像素”的硬性规范；16 pt 是本机 AppKit/Electron/Tauri 应用的主流工程口径。

## Apple 官方口径

### HIG / 设计规范

Apple 当前 HIG 对 menu bar extra 的直接指导是：

- menu bar 高度是 **24 pt**：原文 “The menu bar’s height is 24 pt.” 见 [Apple HIG: The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar#Menu-bar-extras)。
- 建议用 SF Symbol 或 interface icon 表示 menu bar extra；两者都用 **black and clear colors** 定义形状，系统可以对黑色区域套色，使图标在浅色/深色 menu bar 和选中状态都正常。见同页。
- 点击 menu bar extra 时默认应显示 menu，而不是复杂 popover；menu bar extras 可能被系统隐藏，不能依赖它一直存在。见同页。
- Apple 没有在 HIG 中给出 menu bar glyph 的固定像素尺寸、固定 padding 或覆盖率。它只要求 interface icon 保持一致的尺寸、细节、线重和透视，必要时为 optical alignment 加少量 padding。见 [Apple HIG: Icons](https://developer.apple.com/design/human-interface-guidelines/icons)。
- 注意不要把 Apple 对 document icon 的 “10% margin / 约 80% 覆盖” 规则误读成 menu bar 规则；那一段属于 document icon 的 center image，不是 menu bar extra。

### AppKit 官方用法

AppKit 的推荐路径是：

1. 从 `NSStatusBar.system` 创建 `NSStatusItem`。`statusItem(withLength:)` 接受 `squareLength` 或 `variableLength`，并且文档明确说明调用方需要保留返回的 status item，否则它会被释放并从 menu bar 移除。见 [NSStatusBar.statusItem(withLength:)](https://developer.apple.com/documentation/appkit/nsstatusbar/statusItem(withLength:))。
2. 图标-only 的 menu bar extra 用 `NSStatusItem.squareLength`。官方定义是 “A status item length that is equal to the status bar’s thickness.” 见 [NSStatusItem.squareLength](https://developer.apple.com/documentation/appkit/nsstatusitem/squareLength)。
3. 用 `statusItem.button` 自定义外观和行为；官方文档明确提到可设置它的 `image`、target/action、tooltip 等。见 [NSStatusItem.button](https://developer.apple.com/documentation/appkit/nsstatusitem/button) 和 [NSButton.image](https://developer.apple.com/documentation/appkit/nsbutton/image)。
4. template 图像设置 `NSImage.isTemplate = true`。官方讨论要求 template image 只含 black/clear，可用 alpha 表示黑色内容的不透明度；template 不是独立展示图，而是交给控件处理状态和外观。见 [NSImage.isTemplate](https://developer.apple.com/documentation/appkit/nsimage/isTemplate)。
5. `NSStatusBarButton` 是 “The appearance and behavior of an item in the systemwide menu bar.” 见 [NSStatusBarButton](https://developer.apple.com/documentation/appkit/nsstatusbarbutton)。off/不可用外观可用 [appearsDisabled](https://developer.apple.com/documentation/appkit/nsstatusbarbutton/appearsdisabled)。
6. 不要用旧的 `NSStatusItem.image` / `alternateImage` / `highlightMode` API；它们在 [NSStatusItem deprecated symbols](https://developer.apple.com/documentation/appkit/nsstatusitem-deprecated-symbols) 中列出。当前用法应是 `statusItem.button?.image`，见 [NSStatusItem.button](https://developer.apple.com/documentation/appkit/nsstatusitem/button)。

Apple 没有发布 `NSStatusItem` 专用图标推荐像素尺寸。`squareLength` 是按钮/槽位长度，不是图像必须填满的尺寸。

一个文档口径差异需要记录：当前 HIG 说 menu bar 高度 24 pt，但 [NSStatusBar.thickness](https://developer.apple.com/documentation/appkit/nsstatusbar/thickness) 仍写着 default thickness `20.0`，system status bar thickness `22 pixels`。因此不要硬编码 22/24；用 `squareLength` 和运行时布局，把 16 pt 当作 artwork 的主流目标。

## 本机实证

检查方法：

- 对 PNG/TIFF 使用 `sips -g pixelWidth -g pixelHeight`。
- 对 `Assets.car` 使用 `xcrun assetutil --info` 读取 asset name、pixel size 和 scale。
- 对可直接解码的图像，用 CoreGraphics 光栅化后统计 alpha > 0 的 bounding box；表中称为 “alpha bbox”。
- 对二进制只用 `strings` 检查 `NSStatusItem`、`setTemplate:`、`isTemplate` 等符号。这是静态证据，不等于运行时截图证明；下表对结论强度做了区分。

| App | 证据文件 | 画布 / 尺寸 | 实测或推断的 glyph | Template / 颜色证据 |
|---|---|---|---|---|
| WorkBuddy | `/Applications/WorkBuddy.app/Contents/Resources/app.asar.unpacked/resources/trayTemplate.png` 和 `trayTemplate@2x.png` | 22x22 px @1x，44x44 px @2x | alpha bbox 18x18 @1x，36x36 @2x，即约 18 pt glyph，每边 2 px 画布留白 | 不只是文件名推断：`app.asar` 内 `/main/main-bootstrap.js` 定义 `TRAY_LOGICAL_SIZE=16, TRAY_DARWIN_SIZE=22`（entry 内 byte offset 985618），解析 `trayTemplate.png`，并在 macOS 路径调用 `setTemplateImage(true)`（offset 986898）。像素 RGB 为纯黑 + alpha |
| ChatGPT | `/Applications/ChatGPT.app/Contents/Resources/chatgptTemplate.png` 和 `chatgptTemplate@2x.png` | 18x18 px @1x，36x36 px @2x | @1x alpha bbox 18x18；@2x 为 34x34 | 文件名含 `Template`；像素 RGB 为纯黑 + alpha；framework 含 `setTemplate:`、`isTemplate`、`NSStatusItem` 符号 |
| OneDrive | `/Applications/OneDrive.app/Contents/Resources/StatusIcon.tiff`、`StatusIcon_syncing.tiff`、`StatusIcon_paused.tiff`、`StatusIcon_alert.tiff` | 每个 20x20 px | 基础 icon alpha bbox 20x13；syncing/paused/alert 为 20x17 | 像素主体为黑色；主二进制含 `StatusIcon`、`isTemplate`、`setTemplate:`、`NSStatusItem` 符号。静态检查不能证明每个状态都实际置 template，但素材和 API 使用方向一致 |
| BetterDisplay | `/Applications/BetterDisplay.app/Contents/Resources/Assets.car` | `BetterDisplayStatus`：16x16 px @1x、32x32 px @2x；`BetterDisplayStatusUpdate` 同样 16/32 | catalog 未导出源图，未能测 alpha bbox | 主二进制含 `NSStatusItem`、`NSStatusBarButton`、`setTemplate:` 符号；16 pt asset 尺寸是最强结论 |
| Telegram | `/Applications/Telegram.app/Contents/Resources/Assets.car` | `StatusIcon`：16x16 px @1x、32x32 px @2x | catalog 未导出源图，未能测 alpha bbox | 主二进制含 `StatusIcon`、`isTemplate`、`setTemplate:` 符号 |
| iTerm | `/Applications/iTerm.app/Contents/Resources/StatusItem.tiff` | 56x32 px @2x（约 28x16 pt 文件画布） | alpha bbox 32x32 px，即 16x16 pt glyph，文件内左右各 12 px（6 pt）留白 | 主二进制含 `setTemplate:`、`isTemplate`、`statusItemWithLength:`；源图主体接近黑但不是纯黑，静态证据不足以断定它总是 template |
| Clash Verge 2.5.10 | installed binary/source strings plus upstream source for the installed version | `Icon` asset 含 32x32 px @2x（约 16 pt）以及更大 app icon 尺寸；mono tray 另有专用 `tray-icon-mono.ico`，`file` 显示其中含 16x16 与 32x32 PNG frames | mono 模式使用专用 ICO；彩色模式另有品牌 asset | 上游 v2.5.10 源码在 `tray/mod.rs` 99-109 行按 `tray_icon == "monochrome"` 选择 `tray-icon-mono.ico`，383-386 行执行 `builder.icon_as_template(is_monochrome)`。见 [Clash Verge v2.5.10 tray/mod.rs](https://github.com/clash-verge-rev/clash-verge-rev/blob/v2.5.10/src-tauri/src/core/tray/mod.rs)。本机 bundle 版本为 2.5.10；Tauri 的白色 mask 实现不等同于 AppKit 建议的 black/clear 源图 |

本机未找到 Dropbox、Rectangle、Bartender、iStat、Surge 的 app bundle（`/Applications` 与 Spotlight `mdfind` 均无结果），因此本文不虚构它们的表现。可实测样本的共同点是：

- 直接可见的 status glyph 基本落在 **16-18 pt**。
- 图像文件画布常见 **16x16、18x18、20x20、22x22**，不是 24x24 全填充。
- WorkBuddy、ChatGPT、OneDrive 的素材主体都是 black/clear；BetterDisplay、Telegram、iTerm、Clash Verge 的二进制均出现 template API。综合看，template 是默认方向，彩色只是个别品牌/状态选择。

## 对 Go for Buddy 的具体建议

当前实现与本机主流和 Apple 指导的差异：

- [Sources/GoForBuddy.swift](../../Sources/GoForBuddy.swift) 第 351 行用 `NSStatusItem.variableLength`。图标-only 场景下，`squareLength` 更直接、更符合官方常量语义。
- 第 485-502 行把 `GoForBuddy.icns` 或系统 app icon 绘制到 18x18 pt，`fraction` 为 healthy `1.0` / unhealthy `0.4`，且 `image.isTemplate = false`。这是完整彩色 app icon 路线，而不是 menu bar glyph 路线。
- [tests/unit/StatusIconTests.swift](../../tests/unit/StatusIconTests.swift) 第 15-27 行明确断言 `isTemplate == false` 和 alpha coverage `> 0.70`，把“保留完整彩色方形设计”固化成测试口径。若采纳本文建议，测试应改为验证 template、可见尺寸、明暗模式渲染和状态外观。
- `Resources/GoForBuddy.icns` 的代表尺寸是 1024x1024（`sips` 实测）；完整 app icon 的细节和色彩并不适合直接缩到 menu bar。

建议的 AppKit 形态：

```swift
let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
item.button?.imagePosition = .imageOnly
item.button?.image = menuBarGlyph // 16x16 pt, black/clear
item.button?.appearsDisabled = !isHealthy
```

配套要求：

- 保留 `statusItem` 为强引用；`statusItem(withLength:)` 官方文档明确说 receiver 不保留它。当前代码已有 `private var statusItem`，这个方向正确。
- 为 menu bar 单独画一个简化的 Go/Buddy glyph：黑底 alpha、无渐变、无彩色、无文字。彩色品牌 logo 保留给 Dock/app icon。
- 如果继续在代码里合成 `NSImage`，目标 `NSSize(width: 16, height: 16)`；@2x 下 32px，@3x 下 48px。若用设计稿导出，24x24 pt 画布中可见 glyph 保持 16x16 pt，多余区域透明即可。
- 状态表达建议：
  - 运行中：正常 template glyph。
  - 停止/异常：`button.appearsDisabled = true`，或换一个单色 stop/alert glyph；菜单仍应可点击。
  - 避免用 40% alpha 的彩色 app icon 表达状态，因为它同时引入颜色、明暗模式对比和视觉重量三个问题。
- 验证时至少检查：浅色、深色、hover/selected、disabled、非 Retina 和 Retina。template 渲染应由系统统一处理，不应手写两套黑/白 PNG。

## 落地决定（2026-12-11）

用户优先品牌一致性，最终采用“彩色刻意例外”路线：菜单栏使用与 App 图标同源的**绿色飘带**资产（`Resources/MenuBarGlyph.png`，16pt 画布、可见 mark 约 14pt、非 template）。品牌绿 RGB(14,207,111) 在浅色与深色菜单栏上均可读；停止/异常状态仍使用 `appearsDisabled`，不用半透明彩色图标。`scripts/make-menubar-glyph.swift` 可从当前 `GoForBuddy.icns` 重新生成该资产，避免 App 图标更新后菜单栏花纹漂移。
