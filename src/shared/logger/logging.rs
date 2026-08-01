//! 日志初始化。
//!
//! 支持 console + file 双路输出，file 路按天轮转；
//! 由调用方决定是否开启 console（通常 `dev` 模式开启，`product` 模式关闭）。
//!
//! 两路共用紧凑自定义格式 `[YYYYMMDDHHMMSS][LEVEL][file:line] - message`，无 ANSI 颜色，
//! 保证日志文件可读、可 grep、可长久归档。

use chrono::Local;
use std::fmt::Write;
use std::io;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::format::{FormatEvent, Writer};
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::fmt::{FmtContext, FormatFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

/// 日志文件存放目录（相对于运行时工作目录）
const LOG_DIR: &str = "logs";

/// 裁剪文件路径中的冗余前缀，只保留有意义的定位信息。
///
/// 项目自身源码（相对路径如 `src/main.rs`）原样返回；
/// 第三方 crate（cargo registry 绝对路径）裁剪为 `crate名-版本号/src/...`，
/// 例如 `/Users/.../registry/.../sqlx-core-0.9.0/src/logger.rs` → `sqlx-core-0.9.0/src/logger.rs`。
pub(crate) fn shorten_file_path(path: &str) -> &str {
    // 定位最后一个 "/src/"，其前一段通常为 crate 目录（如 sqlx-core-0.9.0）
    if let Some(idx) = path.rfind("/src/") {
        let before = &path[..idx];
        if let Some(start) = before.rfind('/') {
            return &path[start + 1..];
        }
    }
    // 项目自身相对路径（src/main.rs）等无可裁剪前缀，原样返回
    path
}

/// 字段渲染访客：把结构化字段渲染为纯文本（无 ANSI 颜色）。
///
/// - `message` 字段输出纯内容（无引号、无 `message=` 前缀）；
/// - 其余字段输出 `key=value`（值用 `{:?}` 格式，str 自动加引号）；
/// - 多个字段以单空格分隔。
struct PlainVisitor {
    buf: String,
    result: std::fmt::Result,
    first: bool,
}

impl PlainVisitor {
    fn new() -> Self {
        Self {
            buf: String::new(),
            result: Ok(()),
            first: true,
        }
    }

    /// 字段间分隔：首个字段前不加空格，后续字段前补一个空格。
    fn sep(&mut self) {
        if self.first {
            self.first = false;
        } else if self.result.is_ok() {
            self.result = write!(self.buf, " ");
        }
    }
}

impl Visit for PlainVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.sep();
        if self.result.is_ok() {
            self.result = if field.name() == "message" {
                self.buf.write_str(value)
            } else {
                write!(self.buf, "{}={value:?}", field.name())
            };
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.sep();
        if self.result.is_ok() {
            self.result = if field.name() == "message" {
                write!(self.buf, "{value:?}")
            } else {
                write!(self.buf, "{}={value:?}", field.name())
            };
        }
    }
}

/// 紧凑自定义格式器：`[YYYYMMDDHHMMSS][LEVEL][file:line] - message`。
///
/// 刻意不带 ANSI 颜色转义，字段渲染走 [`PlainVisitor`]（非 `DefaultFields`），
/// 保证日志文件可读、可 grep、可长久归档。
struct CompactFormat;

impl<S, N> FormatEvent<S, N> for CompactFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result {
        let meta = event.metadata();
        let ts = Local::now().format("%Y%m%d%H%M%S");
        let file = meta.file().map(shorten_file_path).unwrap_or("?");
        let line = meta.line().unwrap_or(0);

        write!(
            writer,
            "[{}][{}][{}:{}] - ",
            ts,
            meta.level().as_str(),
            file,
            line
        )?;

        // 字段渲染到独立缓冲，纯文本无 ANSI
        let mut visitor = PlainVisitor::new();
        event.record(&mut visitor);
        visitor.result?;
        writer.write_str(&visitor.buf)?;

        writeln!(writer)
    }
}

/// 初始化日志（全局只调用一次）。
///
/// 输出策略：
/// - **file** 路始终开启，日志按天轮转，存放在 `logs/` 目录下；
/// - **console** 路由 `console_enable` 控制，通常 `dev` 模式为 `true`、`product` 为 `false`。
///
/// 日志级别优先级：`RUST_LOG` 环境变量 > `log_level` 参数 > `"info"` 兜底。
/// 默认将 sqlx 系列库的日志压制到 `warn`，避免大量 SQL INFO 刷屏；
/// 用户可用 `RUST_LOG=sqlx=info` 等显式覆盖。
///
/// 返回 [`WorkerGuard`]，调用方必须在程序整个生命周期内持有它，
/// 否则非阻塞 writer 可能在进程退出时丢弃尚未落盘的日志。
pub fn init(log_level: &str, console_enable: bool) -> WorkerGuard {
    let filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(log_level))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    // sqlx 在 INFO 级别会输出每条 SQL 的完整语句，大量刷屏；默认压制到 warn。
    // 若用户通过 RUST_LOG=sqlx=info 等显式放宽，则上面的 try_from_default_env 优先生效。
    let filter = match "sqlx=warn".parse() {
        Ok(d) => filter.add_directive(d),
        Err(_) => filter,
    };

    // file 路始终开启：按天轮转 + NonBlocking，避免 I/O 阻塞业务线程
    let file_appender = tracing_appender::rolling::daily(LOG_DIR, "mas.log");
    let (file_writer, guard) = tracing_appender::non_blocking(file_appender);

    if console_enable {
        // dev：console + file 双路输出
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(io::stdout.and(file_writer))
            .event_format(CompactFormat)
            .init();
    } else {
        // product：仅 file 输出
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(file_writer)
            .event_format(CompactFormat)
            .init();
    }

    guard
}
