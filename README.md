# epubforge

把杂乱的 TXT 小说转成**真正规范的 EPUB 3**——真目录、真元数据、真排版。

[![CI](https://github.com/OWNER/epubforge/actions/workflows/ci.yml/badge.svg)](https://github.com/OWNER/epubforge/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/OWNER/epubforge)](https://github.com/OWNER/epubforge/releases)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

*English: [README.en.md](README.en.md)*

---

## 这个工具解决什么问题

市面上绝大多数 TXT→EPUB 转换器（包括 Calibre 内置转换和各种在线站）只做一件事：把整篇文本塞进一个 XHTML，章节靠一条写死的 `第.*章` 正则去猜。结果是一个**除了后缀名之外完全没沾上 EPUB 好处**的文件：目录一堆垃圾条目、几百万字卡在一个文档里、书库中显示为「未知作者」的空白卡片、正文里还留着「本书由 XX 整理制作」。

epubforge 的目标不是「能转」，而是**把上面每一条都真正做对**。

| | 常见转换器 | epubforge |
|---|---|---|
| 编码 | 猜错就整本乱码 | 8 种候选编码打分择优，GB18030/Big5/UTF-16 全覆盖 |
| 章节识别 | 一条写死的正则 | 模式库并行打分，按序号连续度/章节均匀度/覆盖率择优 |
| 卷结构 | 无 | 卷/章两级目录，楔子番外挂在书级别 |
| 硬折行 | 原样保留，每行一段 | 统计检测 + 还原段落，不给中文塞空格、不拆断数字 |
| 广告水印 | 原样保留 | 规则库 + 高频启发式，每一条删除都写进报告 |
| 元数据 | 空 | 书名/作者/系列/简介/标签/语言，并标注每项的来源 |
| 章节标题 | 原样保留残缺标题 | 可选联网刮削，用官方目录换成正确标题 |
| 封面 | 无 | 按书名确定性生成；刮削时下载官方高清封面 |
| 排版 | 常锁死字体字号 | 只定义结构，字体字号颜色全部留给阅读器 |
| 校验 | 无 | 内置 EPUB 规范自检，可选调用 epubcheck |

---

## 安装

### 下载二进制（推荐）

到 [Releases](https://github.com/OWNER/epubforge/releases) 下载对应平台的压缩包，解压即用，无任何运行时依赖。

| 平台 | 文件 |
|---|---|
| Windows | `epubforge-<版本>-x86_64-pc-windows-msvc.zip`（内含 `epubforge.exe`） |
| macOS (Apple Silicon) | `epubforge-<版本>-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `epubforge-<版本>-x86_64-apple-darwin.tar.gz` |
| Linux | `epubforge-<版本>-x86_64-unknown-linux-musl.tar.gz`（静态链接，任何发行版可用） |
| Linux (ARM) | `epubforge-<版本>-aarch64-unknown-linux-musl.tar.gz` |

macOS 首次运行若被 Gatekeeper 拦下：

```bash
xattr -d com.apple.quarantine ./epubforge
```

### Docker

```bash
docker run --rm -v "$PWD:/work" ghcr.io/OWNER/epubforge "我的小说.txt"
```

镜像内已装好 Noto CJK 字体，封面能正常渲染。

### 从源码编译

```bash
cargo install --git https://github.com/OWNER/epubforge
```

---

## 快速开始

```bash
# 最简单：转换一个文件，EPUB 生成在同目录
epubforge "《山海遗音》测试作者.txt"

# 批量转换整个目录（并行）
epubforge ./小说库 -r -o ./epub输出

# 先看看会怎么处理，不生成文件
epubforge inspect "我的小说.txt" -v
```

转换完成后的输出：

```text
📖 《山海遗音》 — 测试作者
  编码  gb18030  置信度 100%
  清洗  合并硬换行 728 处（第 36 列） · 清除广告 97 行 / 4 类 · 折叠空行 30
  结构  3 卷 / 26 章  [cn-chapter] · 前后记 2 · 14,149 字
  输出  epub输出/山海遗音 - 测试作者.epub  (137.6 KB, 35 个条目)
  校验  通过（检查了 31 个文档）
  耗时  0.08s
```

---

## `inspect`：看清每一步做了什么

所有启发式都可能在某个文件上判断错误，所以每个决策都是可见、可核对的：

```text
  章节模式打分
   ✔ cn-chapter          24 处  得分 0.960  序号连续度 100%  平均 585 字
     cn-hui               0 处  得分 0.000  已排除：匹配数 < 2
     num-only           312 处  得分 0.000  已排除：匹配过于密集，疑似匹配到正文

  被清除的行
       25×  本书由天天书吧整理制作          规则匹配
       24×  （本章完）                      规则匹配
       24×  www.piaotian.com 最新章节…      规则匹配

  结构预览
      前 楔子                                 536 字
    ▸ 风起山海
         第一章 山雨                             537 字
         ...
```

发现识别错了，用 `--chapter-pattern` 给一条自己的正则即可（见下）。

`--json` 可输出机器可读的完整报告，便于批量质检。

---

## 它到底做了什么

### 1. 编码修复

中文 TXT 最大的坑。`chardetng` 这类基于字节的检测器在短文件、纯 ASCII 开头、混入抓取器脏字节时都会失手，所以 epubforge 换了个思路：**用每种候选编码解码一遍，然后给结果打分**。乱码有非常明显的指纹——替换字符、私用区码点、半角片假名、Latin-1 重音字符汤——比从字节猜要可靠得多。

覆盖 UTF-8 / UTF-16(LE/BE) / GB18030 / Big5 / Shift_JIS / EUC-KR / windows-1252，BOM 优先，检出 GBK 时一律按 GB18030（超集）解码。

拿不准时用 `--encoding gbk` 强制指定。

### 2. 硬折行还原

大量老 TXT 是按固定列宽折行的，每个自然段被拆成好几行。直接转换的结果是每行变成一个段落，读起来支离破碎。

检测的关键不是「行宽方差小」——真实章节里还有分隔符、广告短行，几个离群值就能把方差推过任何阈值。真正稳定的信号是**行宽在某个上限附近的聚集度**：折行工具永远不会超过它的列宽，所以大量行紧贴在列宽下方、几乎没有行超过它、且多数行不以句末标点结尾。

还原时不会给中文插入空格，也不会把被拆断的数字拼成 `编号9 2`。

`--join-wraps always|never` 可强制开关。

### 3. 广告清除

两套机制：

- **规则库**：站点水印、下载 URL、`最新章节`、`请记住本站`、`求推荐票`、`书友群`、`（本章完）`、整理组署名等。
- **高频启发式**：任何长度 ≤40 列、且在超过一定比例的章节里重复出现的行，都不是正文。

对话（以引号开头）、分隔符、标题被显式排除，避免误伤。所有删除都会在报告里列出条目和次数——**没有静默删除**。

`--no-ads` 关闭；`keep_patterns` 可加白名单；`extra_ad_patterns` 可加自己的规则。

### 4. 章节与卷识别

不是一条正则，而是一个**模式库**，每个模式跑完全文后对**产出的结果集**打分：

- 序号是不是真的连续递增？（真标题会）
- 章节长度是否合理均匀？（误匹配到正文会产生大量畸形小章）
- 匹配是否覆盖全文，还是只集中在开头？
- 标题是否独占一行、前面有空行？

内置覆盖 `第N章/节`、`第N回`、`第N话`、`第N集/幕/折`、`【N】`、`Chapter N`、`1. 标题`、纯数字行；卷支持 `第N卷/部/篇/季`、`卷N`、`上/中/下卷`。楔子、序章、番外、后记、作者的话等没有序号的特殊章节会单独合并进来，并且**挂在书级别而不是塞进某一卷**。

识别不到时按字数切分（可用 `--fallback single|fail` 改变），并在报告里明确警告。

自定义：

```bash
epubforge book.txt --chapter-pattern '^\s*◆◆◆\s*(?P<num>\d+)\s*◆◆◆\s*$'
```

命名捕获组 `num`（序号）和 `title`（标题）会被使用。加 `--only-custom-patterns` 可完全弃用内置库。

### 5. 元数据

按优先级从低到高层叠：**文件名 → 正文头部 → 配置文件 → 命令行**。

- 文件名支持 `《书名》作者.txt`、`【作者】书名.txt`、`书名 - 作者.txt`、`书名（作者）.txt`，并自动剥掉 `(校对版全本)`、`【完结】`、`更新至xxx章` 这类上传噪声。
- 正文头部识别 `书名：`、`作者：`、`分类：`、`简介：` 块，识别后**从正文中移除**，不会变成一个莫名其妙的第一章。
- 语言自动判定 `zh-Hans` / `zh-Hant` / `en`。这不是装饰：阅读器据此选择断行规则和标点挤压方式。

书籍标识符由「书名+作者」确定性推导，所以**重新转换同一本书不会在书库里变成另一本**。

### 6. 封面

按书名 hash 确定性生成配色，同一本书永远得到同一张封面。用 resvg 栅格化为 PNG（Kindle 等设备对 SVG 封面支持不佳）；找不到 CJK 字体时降级为内嵌 SVG。

`--cover my.jpg` 用自己的图，`--no-cover` 不要。

### 7. 排版

内置样式表的设计原则是：**只定义结构，不定义外观**。

不设 `font-family`、不设 `font-size`、不设 `color`、不用 `!important`。这些属于阅读器和用户——劣质 EPUB 最普遍的毛病就是把字体钉死成 16px 黑色宋体，然后和用户的设置打架，暗色模式下一片惨状。因为不声明任何颜色，**暗色模式自动就是对的**。

样式表负责的是：中文首行缩进两字（拉丁文自动切换成段间距）、标题层级与分页避头尾、场景分隔符、诗歌/书信块、封面页与书名页。

`--css my.css` 完全替换，配置里的 `extra_css` 追加。

### 8. 校验

`epubcheck` 是权威校验器，但它是个 Java 程序，没法塞进单文件二进制。所以内置了一套实用检查：

- mimetype 是否是第一个条目、是否未压缩
- manifest 项是否都真实存在、spine 引用是否有效、id 是否重复
- 是否有 `properties="nav"` 的导航文档
- **每个 XHTML/OPF/NCX 是否良构**，包括未转义的 `&`（这是转换出的 EPUB 打不开的经典原因）

系统上装了 `epubcheck` 的话，加 `--epubcheck` 可以再跑一遍权威校验。

---

## 联网刮削元数据

TXT 能自带的只有书名和作者，**简介、分类标签、完结状态、封面、以及正确的章节标题**都没有。加 `--scrape` 就能从书源站补齐：

```bash
# 用推断出的书名+作者去搜索
epubforge "《斗破苍穹》天蚕土豆.txt" --scrape

# txt 里没有书名作者信息时，自己指定（同时作为搜索词）
epubforge book.txt --scrape --title "斗破苍穹" --author "天蚕土豆"

# 搜索匹配不准，或者你已经知道是哪本，直接给链接
epubforge book.txt --scrape-url "https://www.qidian.com/book/1209977/"

# 批量：不询问，采用最佳匹配
epubforge ./书库 -r --scrape --scrape-auto
```

单本转换且在终端里时会列出候选让你选；批量或加了 `--scrape-auto` 则自动采用。

### 最有用的部分：采用官方章节标题

盗版打包的 txt 里章节标题经常是残缺的——只剩「第一章」没有标题正文，或者有错字。刮削会拿官方目录把它们换成正确的：

```text
  结构  12 章  [cn-chapter] · 4,482 字
  刮削  qidian · 斗破苍穹 / 天蚕土豆  匹配度 80
        补全 日期·简介·标签 · 封面已下载 · 官方标题 12/12 已采用（改写 12）

  结构预览
         第一章 陨落的天才          ← 原本只有「第一章」
         第二章 斗气大陆
         第三章 客人
```

对齐不是简单按顺序贴，因为官方目录里有 txt 根本没有的内容（作品相关、感言、番外），而且**序号会重复**——《斗破苍穹》的「新世界」卷从「第一章」重新计数，和正文的第一章撞号。

做法是把官方目录按序号切成**单调递增段**：序号回落的地方自然断开，撞号消失。然后用本地章节的序号范围选重叠度最高的那一段，段内按序号对应。官方多出来的无序号条目永远进不了任何段，所以不会被硬塞给本地章节。

安全阀：对得上的比例低于 60%（`--title-match-ratio` 可调）就**整体放弃**，一个标题都不改，并在报告里说明原因。搜错书不会把你的目录写乱。

`--no-official-titles` 只要元数据、不动标题。

### 数据来源与边界

| 来源 | 提供 |
|---|---|
| 站点搜索页 | bookId、书名、作者、分类、状态、字数、简介、封面 |
| 书籍页 `og:novel:*` | 完整简介、二级分类、完结状态、更新时间、封面 |
| 相关标签块 | 智能标签（热血、爽文…） |
| 目录页 | 权威卷/章标题 |
| 封面 CDN | 高清 JPEG |

`og:novel:*` 是**通用协议**，多数中文小说站都实现了，所以 `--scrape-url` 给任何这类站点的书籍页都能工作，不限于起点。

几条写死的原则：

- **只刮元数据，绝不请求章节正文**——那是版权内容。
- **不绕过任何访问校验。** 只走正常服务端渲染的页面；站点若返回校验挑战，直接放弃刮削并回退到本地推断，不会去研究怎么绕过。
- **限速**：默认两次请求间隔 1.5 秒（`--scrape-delay`），全局串行，开了刮削就不并行转换。
- **失败不影响转换**：网络不通、搜不到、页面结构变了——一律照常出 EPUB，只在报告里写一行。
- 刮削是可选编译特性，`--no-default-features` 可以把联网能力整个去掉。

用于个人书库整理。请遵守目标站点的使用条款，不要拿它做高频批量抓取。

---

## 配置文件

放一份 `epubforge.toml` 在 TXT 同目录（对该目录所有 txt 生效），或 `<文件名>.epubforge.toml`（只对那一本生效）。命令行参数优先级最高。

```bash
epubforge init          # 生成一份带注释的完整示例
```

```toml
profile = "webnovel"    # webnovel | published | lightnovel | raw

[meta]
series = "山海三部曲"
series_index = 1
tags = ["玄幻", "完结"]

[clean]
join_hard_wraps = "auto"
extra_ad_patterns = ['本文首发于.*论坛']
keep_patterns = ['未完待续']       # 白名单，永不当作广告
convert = "none"                   # none | hans | hant | tw | hk | cn

[detect]
volumes = true
min_chapter_chars = 150
fallback = "split"

[output]
filename = "{series}{series_index} {title} - {author}"
cover = "auto"                     # 或 { file = "cover.jpg" }
epub2_compat = true
split_volumes = false
```

### 预设（profile）

| 预设 | 适用 | 行为 |
|---|---|---|
| `webnovel` | 网文连载（默认） | 全部清洗开启，卷/章两级，识别不到按字数切 |
| `published` | 出版书 | 不合并换行（尊重原排版），广告阈值放宽，不切分 |
| `lightnovel` | 轻小说 | 允许更短的章节 |
| `raw` | 只要结构 | 不清广告、不改标点、不合并换行 |

---

## 常用命令

```bash
# 强制编码 + 手动指定元数据
epubforge book.txt --encoding gbk --title "书名" --author "作者"

# 繁简转换（词汇级）
epubforge book.txt --convert-to hant

# 每卷输出一个 EPUB，自动关联成系列
epubforge book.txt --split-volumes --filename "{series} {series_index} - {title}"

# 出版书：保留原有换行
epubforge book.txt --profile published

# 批量质检：只看有没有问题
epubforge ./书库 -r --json | jq '.[] | select(.outputs[].errors > 0)'
```

退出码：`0` 成功；`1` 转换失败；`2` 转换成功但校验有错误——适合在 CI 里用。

---

## 已知限制

- **诗歌/书信块不自动识别。** 数据模型里有 `verse` 类型，但自动判定的误伤率太高（中文诗句同样以句号结尾），v0.1 不做。
- **不做脚注配对。** 行内 `[1]` 与章末注释的自动关联在规划中，目前注释按普通段落处理。
- **插图仅支持外部指定或刮削下载的封面**，暂不扫描同目录图片内嵌。
- **不解析 HTML/Markdown 输入**，只吃纯文本。
- 繁简转换依赖 `zhconv` 特性，编译时可用 `--no-default-features` 去掉（二进制会小约 5 MB）。

---

## 开发

```bash
cargo test --all-features        # 118 个测试，含端到端的脏样本转换
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo build --release
```

端到端测试会在内存里造一个真实脏度的样本——GB18030 编码、抓取器头部、36 列硬折行、每章三种广告水印、三卷结构外加楔子和番外——转换后逐项断言产物的容器结构、目录嵌套、元数据和正文内容。

代码结构：

```
src/
  encoding.rs   编码检测（候选打分）
  clean.rs      清洗管线（折行还原 / 广告 / 标点 / 空行）
  detect.rs     章节与卷识别（模式库打分）
  meta.rs       元数据推断与来源标注
  book.rs       结构化数据模型
  cover.rs      封面生成与栅格化
  epub.rs       EPUB 3 打包（OPF / nav / NCX / XHTML）
  scrape/       联网刮削：provider 抽象 / 通用 og:novel 解析 / 起点站
  align.rs      官方章节标题对齐（单调递增段匹配）
  validate.rs   产物校验
  report.rs     报告渲染（终端 / JSON）
  config.rs     配置与预设层叠
assets/
  main.css                    内置样式表
  epubforge.example.toml      示例配置
```

## License

MIT
