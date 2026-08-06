//! epubforge CLI.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use rayon::prelude::*;

use epubforge::config::{AutoFlag, Config, CoverMode, Fallback, Profile, Variant};
use epubforge::report::{self, Style};
use epubforge::scrape::Candidate;
use epubforge::{
    analyze, collect_inputs, convert, scrape_into, search_candidates, write_outputs, Conversion,
    ConvertOptions, ScrapeOptions,
};

#[derive(Parser, Debug)]
#[command(
    name = "epubforge",
    version,
    about = "把杂乱的 TXT 小说转成规范的 EPUB 3——真目录、真元数据、真排版",
    long_about = "epubforge 把纯文本小说转换成结构完整的 EPUB 3：\n\
                  自动修复编码、合并硬换行、清除广告行、识别卷/章结构、\n\
                  生成两级目录与完整元数据，并对产物做规范校验。",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    convert: ConvertArgs,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 转换 TXT 为 EPUB（默认命令，可省略）
    Convert(ConvertArgs),
    /// 只分析不生成文件：看清编码、章节识别与清洗结果
    Inspect(InspectArgs),
    /// 在当前目录生成一份示例配置 epubforge.toml
    Init(InitArgs),
}

#[derive(Args, Debug, Clone)]
struct SharedArgs {
    /// 配置文件路径（默认自动查找同目录的 epubforge.toml）
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// 预设：webnovel（网文，默认）/ published（出版）/ lightnovel（轻小说）/ raw（不处理）
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,

    /// 强制指定输入编码，例如 gbk / big5 / utf-16le
    #[arg(long, value_name = "LABEL")]
    encoding: Option<String>,

    /// 书名，覆盖从文件名和正文头部推断的结果
    #[arg(long)]
    title: Option<String>,
    /// 作者
    #[arg(long)]
    author: Option<String>,
    /// BCP-47 语言标记，例如 zh-Hans / zh-Hant / en
    #[arg(long)]
    language: Option<String>,
    /// 出版方
    #[arg(long)]
    publisher: Option<String>,
    /// 简介，会写入元数据并显示在书名页
    #[arg(long)]
    description: Option<String>,
    /// 系列名，书库会据此把同系列的书归到一起
    #[arg(long)]
    series: Option<String>,
    /// 在系列中的序号
    #[arg(long, value_name = "N")]
    series_index: Option<f32>,
    /// 标签，可重复或用逗号分隔
    #[arg(long, value_delimiter = ',')]
    tags: Vec<String>,

    /// 自定义章节标题正则，可重复；命名捕获组 num / title 会被使用
    #[arg(long = "chapter-pattern", value_name = "REGEX")]
    chapter_patterns: Vec<String>,
    /// 自定义卷标题正则，可重复
    #[arg(long = "volume-pattern", value_name = "REGEX")]
    volume_patterns: Vec<String>,
    /// 只用自定义正则，忽略内置模式库
    #[arg(long)]
    only_custom_patterns: bool,
    /// 不识别卷结构，输出单级目录
    #[arg(long)]
    no_volumes: bool,
    /// 识别不到章节时的处理方式
    #[arg(long, value_enum)]
    fallback: Option<FallbackArg>,

    /// 不清除广告行
    #[arg(long)]
    no_ads: bool,
    /// 硬换行合并策略
    #[arg(long, value_enum, value_name = "MODE")]
    join_wraps: Option<JoinArg>,
    /// 不做标点规范化
    #[arg(long)]
    no_punctuation: bool,
    /// 繁简转换目标
    #[arg(long = "convert-to", value_enum, value_name = "VARIANT")]
    convert_to: Option<VariantArg>,

    /// 联网刮削元数据：用书名+作者搜索，补全简介/标签/封面并采用官方章节标题
    #[arg(long)]
    scrape: bool,
    /// 直接指定书籍链接，跳过搜索（隐含 --scrape）
    #[arg(long, value_name = "URL")]
    scrape_url: Option<String>,
    /// 搜索结果不够确信时也采用最佳匹配，不询问
    #[arg(long)]
    scrape_auto: bool,
    /// 刮削时不采用官方章节标题
    #[arg(long)]
    no_official_titles: bool,
    /// 刮削时不下载官方封面
    #[arg(long)]
    no_cover_download: bool,
    /// 采用官方标题所需的最低章节对应比例（0–1）
    #[arg(long, value_name = "RATIO", default_value = "0.6")]
    title_match_ratio: f32,
    /// 两次网络请求之间的最小间隔（毫秒）
    #[arg(long, value_name = "MS", default_value = "1500")]
    scrape_delay: u64,

    /// 详细输出
    #[arg(short, long)]
    verbose: bool,
    /// 只输出错误
    #[arg(short, long)]
    quiet: bool,
    /// 以 JSON 输出报告
    #[arg(long)]
    json: bool,
}

impl SharedArgs {
    /// Online lookup is on when asked for, or implied by an explicit URL.
    fn scrape_options(&self) -> Option<ScrapeOptions> {
        if !self.scrape && self.scrape_url.is_none() {
            return None;
        }
        Some(ScrapeOptions {
            url: self.scrape_url.clone(),
            query_title: self.title.clone(),
            query_author: self.author.clone(),
            auto: self.scrape_auto,
            adopt_titles: !self.no_official_titles,
            min_title_ratio: self.title_match_ratio.clamp(0.0, 1.0),
            download_cover: !self.no_cover_download,
            delay: Duration::from_millis(self.scrape_delay),
        })
    }
}

#[derive(Args, Debug, Clone)]
struct ConvertArgs {
    /// 输入的 .txt 文件或目录
    #[arg(value_name = "INPUT", required = true)]
    inputs: Vec<PathBuf>,

    /// 输出目录（默认与输入同目录）
    #[arg(short = 'o', long, value_name = "DIR")]
    output_dir: Option<PathBuf>,

    /// 输出文件名模板，占位符 {title} {author} {series} {series_index} {stem}
    #[arg(long, value_name = "TEMPLATE")]
    filename: Option<String>,

    /// 使用指定图片作为封面
    #[arg(long, value_name = "FILE")]
    cover: Option<PathBuf>,
    /// 不生成封面
    #[arg(long, conflicts_with = "cover")]
    no_cover: bool,
    /// 用自定义 CSS 替换内置样式表
    #[arg(long, value_name = "FILE")]
    css: Option<PathBuf>,

    /// 每卷输出一个 EPUB
    #[arg(long)]
    split_volumes: bool,
    /// 不生成书名页
    #[arg(long)]
    no_title_page: bool,
    /// 不生成 toc.ncx（放弃 EPUB 2 兼容）
    #[arg(long)]
    no_epub2: bool,

    /// 递归处理子目录
    #[arg(short, long)]
    recursive: bool,
    /// 并行任务数（默认按 CPU 核数）
    #[arg(short = 'j', long, value_name = "N")]
    jobs: Option<usize>,
    /// 覆盖已存在的输出文件
    #[arg(short, long)]
    force: bool,

    /// 跳过产物校验
    #[arg(long)]
    no_validate: bool,
    /// 额外调用系统上的 epubcheck（若已安装）
    #[arg(long)]
    epubcheck: bool,

    #[command(flatten)]
    shared: SharedArgs,
}

#[derive(Args, Debug, Clone)]
struct InspectArgs {
    /// 输入的 .txt 文件或目录
    #[arg(value_name = "INPUT", required = true)]
    inputs: Vec<PathBuf>,

    /// 递归处理子目录
    #[arg(short, long)]
    recursive: bool,

    #[command(flatten)]
    shared: SharedArgs,
}

#[derive(Args, Debug, Clone)]
struct InitArgs {
    /// 写入位置（默认 ./epubforge.toml）
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// 覆盖已存在的文件
    #[arg(short, long)]
    force: bool,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum ProfileArg {
    Webnovel,
    Published,
    Lightnovel,
    Raw,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum JoinArg {
    Auto,
    Always,
    Never,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum VariantArg {
    None,
    Hans,
    Hant,
    Tw,
    Hk,
    Cn,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum FallbackArg {
    Split,
    Single,
    Fail,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("\x1b[31m错误\x1b[0m {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Init(args)) => cmd_init(args),
        Some(Command::Inspect(args)) => cmd_inspect(args),
        Some(Command::Convert(args)) => cmd_convert(args),
        None => cmd_convert(cli.convert),
    }
}

fn cmd_init(args: InitArgs) -> Result<ExitCode> {
    let path = args.path.unwrap_or_else(|| PathBuf::from("epubforge.toml"));
    if path.exists() && !args.force {
        anyhow::bail!("{} 已存在，加 --force 覆盖", path.display());
    }
    std::fs::write(&path, Config::example_toml())
        .with_context(|| format!("writing {}", path.display()))?;
    println!("已写入 {}", path.display());
    Ok(ExitCode::SUCCESS)
}

fn cmd_inspect(args: InspectArgs) -> Result<ExitCode> {
    let inputs = collect_inputs(&args.inputs, args.recursive)?;
    let style = if args.shared.json {
        Style::plain()
    } else {
        Style::auto()
    };
    let mut failures = 0usize;

    for input in &inputs {
        let cfg = build_config(&args.shared, None, input)?;
        match analyze(input, &cfg, args.shared.encoding.as_deref()) {
            Ok(mut a) => {
                // `inspect --scrape` previews exactly what a conversion would
                // apply, without writing anything.
                if let Some(scrape) = args.shared.scrape_options() {
                    scrape_into(&mut a, &scrape, None);
                }
                if args.shared.json {
                    // Reuse the conversion schema with an empty output list.
                    let conv = epubforge::Conversion {
                        analysis: a,
                        outputs: Vec::new(),
                        elapsed: std::time::Duration::ZERO,
                    };
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report::conversion_json(&conv))?
                    );
                } else {
                    print!(
                        "{}",
                        report::render_analysis(&a, style, args.shared.verbose)
                    );
                }
            }
            Err(e) => {
                failures += 1;
                eprintln!("\x1b[31m失败\x1b[0m {}: {e:#}", input.display());
            }
        }
    }
    Ok(if failures > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_convert(args: ConvertArgs) -> Result<ExitCode> {
    let inputs = collect_inputs(&args.inputs, args.recursive)?;
    let style = if args.shared.json {
        Style::plain()
    } else {
        Style::auto()
    };

    if let Some(jobs) = args.jobs {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs.max(1))
            .build_global()
            .ok();
    }

    let scrape = args.shared.scrape_options();
    let opts = ConvertOptions {
        forced_encoding: args.shared.encoding.clone(),
        validate: !args.no_validate,
        epubcheck: args.epubcheck,
        force: args.force,
        scrape: scrape.clone(),
    };

    let results: Vec<(PathBuf, Result<Conversion>)> = match &scrape {
        // Scraping runs sequentially: outgoing requests are globally throttled
        // anyway, so parallelism buys nothing, and the candidate prompt needs
        // exclusive use of the terminal.
        Some(scrape) => inputs
            .iter()
            .map(|input| {
                let outcome = build_config(&args.shared, Some(&args), input).and_then(|cfg| {
                    convert_scraping(
                        input,
                        &cfg,
                        &opts,
                        scrape,
                        inputs.len(),
                        style,
                        !args.shared.json && !args.shared.quiet,
                    )
                });
                (input.clone(), outcome)
            })
            .collect(),
        None => inputs
            .par_iter()
            .map(|input| {
                let outcome = build_config(&args.shared, Some(&args), input)
                    .and_then(|cfg| convert(input, &cfg, &opts));
                (input.clone(), outcome)
            })
            .collect(),
    };

    let mut failures = 0usize;
    let mut validation_errors = 0usize;
    let mut json_reports = Vec::new();

    for (input, outcome) in &results {
        match outcome {
            Ok(conversion) => {
                validation_errors += conversion
                    .outputs
                    .iter()
                    .filter_map(|o| o.validation.as_ref())
                    .map(|v| v.errors())
                    .sum::<usize>();
                if args.shared.json {
                    json_reports.push(report::conversion_json(conversion));
                } else if !args.shared.quiet {
                    print!("{}", report::render_conversion(conversion, style));
                }
            }
            Err(e) => {
                failures += 1;
                eprintln!("\x1b[31m失败\x1b[0m {}: {e:#}", input.display());
            }
        }
    }

    if args.shared.json {
        println!("{}", serde_json::to_string_pretty(&json_reports)?);
    } else if inputs.len() > 1 && !args.shared.quiet {
        println!(
            "\n共 {} 个文件，成功 {}，失败 {}",
            inputs.len(),
            inputs.len() - failures,
            failures
        );
    }

    Ok(if failures > 0 {
        ExitCode::from(1)
    } else if validation_errors > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

/// Convert one book with an online lookup, prompting for the match when the
/// session can support it.
fn convert_scraping(
    input: &std::path::Path,
    cfg: &Config,
    opts: &ConvertOptions,
    scrape: &ScrapeOptions,
    total_inputs: usize,
    style: Style,
    allow_prompt: bool,
) -> Result<Conversion> {
    let start = std::time::Instant::now();
    let mut analysis = analyze(input, cfg, opts.forced_encoding.as_deref())?;

    // Asking only makes sense for a single book, on a terminal, when the user
    // has not already told us which one it is.
    let interactive = scrape.url.is_none()
        && !scrape.auto
        && total_inputs == 1
        && allow_prompt
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();

    let mut skipped = false;
    let chosen = if interactive {
        match search_candidates(&analysis, scrape) {
            Ok(candidates) if !candidates.is_empty() => {
                match prompt_for_candidate(&candidates, style) {
                    Some(c) => Some(c),
                    None => {
                        skipped = true;
                        None
                    }
                }
            }
            Ok(_) => None,
            Err(e) => {
                eprintln!("{} 搜索失败：{e:#}", style.warn_tag());
                skipped = true;
                None
            }
        }
    } else {
        None
    };

    if !skipped {
        scrape_into(&mut analysis, scrape, chosen.as_ref());
    }

    let outputs = write_outputs(&analysis, cfg, opts)?;
    Ok(Conversion {
        analysis,
        outputs,
        elapsed: start.elapsed(),
    })
}

/// Show the search hits and let the user pick one. `None` means "skip".
fn prompt_for_candidate(candidates: &[Candidate], style: Style) -> Option<Candidate> {
    let shown: Vec<&Candidate> = candidates.iter().take(8).collect();

    println!("\n{}", style.heading("搜索到以下结果"));
    for (i, c) in shown.iter().enumerate() {
        println!(
            "  {:>2}. {}  {}  {}",
            i + 1,
            c.title,
            c.author.as_deref().unwrap_or("佚名"),
            style.dim_text(&format!(
                "{} · {} · 匹配度 {:.0}",
                c.sub_category
                    .as_deref()
                    .or(c.category.as_deref())
                    .unwrap_or("—"),
                c.words.as_deref().unwrap_or("字数未知"),
                c.score
            ))
        );
    }
    print!("\n选择编号（回车采用第 1 项，输入 s 跳过刮削）: ");
    std::io::stdout().flush().ok();

    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return None;
    }
    let line = line.trim();
    if line.eq_ignore_ascii_case("s") || line.eq_ignore_ascii_case("skip") {
        return None;
    }
    if line.is_empty() {
        return shown.first().map(|c| (*c).clone());
    }
    match line.parse::<usize>() {
        Ok(n) if n >= 1 && n <= shown.len() => Some(shown[n - 1].clone()),
        _ => {
            eprintln!("无法识别的输入，已跳过刮削");
            None
        }
    }
}

/// Layer profile defaults < config file < CLI flags.
fn build_config(
    shared: &SharedArgs,
    convert: Option<&ConvertArgs>,
    input: &std::path::Path,
) -> Result<Config> {
    let config_path = shared.config.clone().or_else(|| Config::discover(input));
    let mut cfg = match &config_path {
        Some(p) => Config::load(p)?,
        None => Config::for_profile(Profile::default()),
    };

    if let Some(p) = shared.profile {
        let profile = match p {
            ProfileArg::Webnovel => Profile::Webnovel,
            ProfileArg::Published => Profile::Published,
            ProfileArg::Lightnovel => Profile::Lightnovel,
            ProfileArg::Raw => Profile::Raw,
        };
        // An explicit --profile resets the defaults, then the file is reapplied.
        let base = Config::for_profile(profile);
        cfg = Config {
            profile,
            meta: cfg.meta,
            clean: if config_path.is_some() {
                cfg.clean
            } else {
                base.clean
            },
            detect: if config_path.is_some() {
                cfg.detect
            } else {
                base.detect
            },
            output: if config_path.is_some() {
                cfg.output
            } else {
                base.output
            },
        };
    }

    // --- metadata overrides ---
    if shared.title.is_some() {
        cfg.meta.title = shared.title.clone();
    }
    if shared.author.is_some() {
        cfg.meta.author = shared.author.clone();
    }
    if shared.language.is_some() {
        cfg.meta.language = shared.language.clone();
    }
    if shared.publisher.is_some() {
        cfg.meta.publisher = shared.publisher.clone();
    }
    if shared.description.is_some() {
        cfg.meta.description = shared.description.clone();
    }
    if shared.series.is_some() {
        cfg.meta.series = shared.series.clone();
    }
    if shared.series_index.is_some() {
        cfg.meta.series_index = shared.series_index;
    }
    if !shared.tags.is_empty() {
        cfg.meta.subjects = shared.tags.clone();
    }

    // --- detection overrides ---
    cfg.detect
        .extra_chapter_patterns
        .extend(shared.chapter_patterns.iter().cloned());
    cfg.detect
        .extra_volume_patterns
        .extend(shared.volume_patterns.iter().cloned());
    if shared.only_custom_patterns {
        cfg.detect.replace_builtin_patterns = true;
    }
    if shared.no_volumes {
        cfg.detect.volumes = false;
    }
    if let Some(f) = shared.fallback {
        cfg.detect.fallback = match f {
            FallbackArg::Split => Fallback::Split,
            FallbackArg::Single => Fallback::Single,
            FallbackArg::Fail => Fallback::Fail,
        };
    }

    // --- cleaning overrides ---
    if shared.no_ads {
        cfg.clean.strip_ads = false;
    }
    if shared.no_punctuation {
        cfg.clean.normalize_punctuation = false;
    }
    if let Some(j) = shared.join_wraps {
        cfg.clean.join_hard_wraps = match j {
            JoinArg::Auto => AutoFlag::Auto,
            JoinArg::Always => AutoFlag::Always,
            JoinArg::Never => AutoFlag::Never,
        };
    }
    if let Some(v) = shared.convert_to {
        cfg.clean.convert = match v {
            VariantArg::None => Variant::None,
            VariantArg::Hans => Variant::Hans,
            VariantArg::Hant => Variant::Hant,
            VariantArg::Tw => Variant::Tw,
            VariantArg::Hk => Variant::Hk,
            VariantArg::Cn => Variant::Cn,
        };
    }

    // --- output overrides ---
    if let Some(c) = convert {
        if c.output_dir.is_some() {
            cfg.output.dir = c.output_dir.clone();
        }
        if let Some(f) = &c.filename {
            cfg.output.filename = f.clone();
        }
        if c.no_cover {
            cfg.output.cover = CoverMode::None;
        } else if let Some(path) = &c.cover {
            cfg.output.cover = CoverMode::File(path.clone());
        }
        if c.css.is_some() {
            cfg.output.css = c.css.clone();
        }
        if c.split_volumes {
            cfg.output.split_volumes = true;
        }
        if c.no_title_page {
            cfg.output.title_page = false;
        }
        if c.no_epub2 {
            cfg.output.epub2_compat = false;
        }
    }

    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn bare_input_is_treated_as_convert() {
        let cli = Cli::try_parse_from(["epubforge", "book.txt"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(cli.convert.inputs, vec![PathBuf::from("book.txt")]);
    }

    #[test]
    fn explicit_convert_subcommand() {
        let cli = Cli::try_parse_from(["epubforge", "convert", "a.txt", "-o", "out"]).unwrap();
        match cli.command {
            Some(Command::Convert(a)) => {
                assert_eq!(a.output_dir, Some(PathBuf::from("out")));
            }
            _ => panic!("expected convert"),
        }
    }

    #[test]
    fn inspect_subcommand() {
        let cli = Cli::try_parse_from(["epubforge", "inspect", "a.txt", "-v"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Inspect(_))));
    }

    #[test]
    fn cover_flags_are_mutually_exclusive() {
        assert!(
            Cli::try_parse_from(["epubforge", "a.txt", "--cover", "c.jpg", "--no-cover"]).is_err()
        );
    }
}
