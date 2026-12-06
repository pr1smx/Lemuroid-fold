use egui::{Color32, RichText};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_LOG_LINES: usize = 600;

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub text: String,
}

pub struct LogBuffer {
    lines: Mutex<VecDeque<LogEntry>>,
    partial: Mutex<String>,
}

impl LogBuffer {
    fn new() -> Self {
        Self {
            lines: Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            partial: Mutex::new(String::new()),
        }
    }

    pub fn global() -> Arc<Self> {
        static INSTANCE: OnceLock<Arc<LogBuffer>> = OnceLock::new();
        Arc::clone(INSTANCE.get_or_init(|| Arc::new(LogBuffer::new())))
    }

    pub fn push_chunk(&self, chunk: &str) {
        let mut partial = self.partial.lock().unwrap();
        partial.push_str(chunk);
        while let Some(pos) = partial.find('\n') {
            let line = partial[..pos].trim_end_matches('\r').to_string();
            partial.drain(..=pos);
            if !line.is_empty() {
                let mut lines = self.lines.lock().unwrap();
                if lines.len() >= MAX_LOG_LINES {
                    lines.pop_front();
                }
                lines.push_back(LogEntry { text: line });
            }
        }
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.text.clone())
            .collect()
    }

    pub fn clear(&self) {
        self.lines.lock().unwrap().clear();
    }

    pub fn count(&self) -> usize {
        self.lines.lock().unwrap().len()
    }
}

pub struct BufferWriter {
    buf: Arc<LogBuffer>,
}

impl io::Write for BufferWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let s = String::from_utf8_lossy(data);
        self.buf.push_chunk(&s);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct BufferMakeWriter {
    buf: Arc<LogBuffer>,
}

impl BufferMakeWriter {
    pub fn new(buf: Arc<LogBuffer>) -> Self {
        Self { buf }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufferMakeWriter {
    type Writer = BufferWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufferWriter {
            buf: Arc::clone(&self.buf),
        }
    }
}

/// Renders an embedded dark terminal-style log panel inside the app UI.
pub fn render_embedded_console(
    ctx: &egui::Context,
    open: &mut bool,
    auto_scroll: &mut bool,
) {
    if !*open {
        return;
    }
    let buf = LogBuffer::global();
    let lines = buf.snapshot();

    egui::TopBottomPanel::bottom("embedded_console_panel")
        .resizable(true)
        .default_height(190.0)
        .min_height(110.0)
        .max_height(420.0)
        .frame(
            egui::Frame::NONE
                .fill(Color32::from_rgb(11, 13, 18))
                .inner_margin(egui::Margin::symmetric(10, 6)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("🖥 内置控制台日志")
                        .strong()
                        .color(Color32::from_rgb(100, 210, 255)),
                );
                ui.label(RichText::new(format!("({} 条)", lines.len())).weak().small());
                ui.separator();
                ui.checkbox(auto_scroll, "自动滚到底部");
                if ui.small_button("📋 复制全部").clicked() {
                    ctx.copy_text(lines.join("\n"));
                }
                if ui.small_button("🗑 清空").clicked() {
                    buf.clear();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✕ 收起").clicked() {
                        *open = false;
                    }
                });
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(*auto_scroll)
                .show(ui, |ui| {
                    if lines.is_empty() {
                        ui.label(RichText::new("暂无运行日志...").monospace().weak());
                    } else {
                        for line in &lines {
                            let color = if line.contains(" ERROR ") {
                                Color32::from_rgb(255, 110, 110)
                            } else if line.contains(" WARN ") {
                                Color32::from_rgb(255, 210, 95)
                            } else if line.contains(" DEBUG ") {
                                Color32::from_rgb(145, 160, 180)
                            } else {
                                Color32::from_rgb(205, 225, 240)
                            };
                            ui.label(RichText::new(line).monospace().size(12.0).color(color));
                        }
                    }
                });
        });
}
