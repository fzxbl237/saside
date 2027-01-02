use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write as IoWrite};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use super::sas_format::SasFormat;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Number(f64),
    Text(Box<str>),
    #[allow(dead_code)]
    Bytes(Box<[u8]>),
    Missing(Option<char>),
}

impl Cell {
    pub fn number(value: f64) -> Self {
        if value.is_nan() {
            Self::Missing(None)
        } else {
            Self::Number(value)
        }
    }

    pub fn display(&self) -> String {
        match self {
            Self::Number(value) => value.to_string(),
            Self::Text(value) => value.to_string(),
            Self::Bytes(bytes) => {
                let mut hex = String::from("0x");
                for byte in bytes {
                    let _ = write!(hex, "{byte:02X}");
                }
                hex
            }
            Self::Missing(Some(tag)) => format!(".{tag}"),
            Self::Missing(None) => ".".into(),
        }
    }

    #[allow(dead_code)]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Number(_) => "数值",
            Self::Text(_) => "文本",
            Self::Bytes(_) => "原始字节",
            Self::Missing(Some(_)) => "特殊缺失值",
            Self::Missing(None) => "缺失值",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatasetMetadata {
    pub name: String,
    pub label: String,
    pub row_count: u64,
    pub column_count: usize,
    pub row_length: u64,
    pub compression: String,
    pub created: String,
    pub modified: String,
    pub encoding: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub is_numeric: bool,
    pub length: u32,
    pub label: String,
    pub format: String,
    pub varnum: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Dataset {
    #[allow(dead_code)]
    pub lib: String,
    #[allow(dead_code)]
    pub name: String,
    pub metadata: Option<DatasetMetadata>,
    pub variables: Vec<ColumnMeta>,
    pub names: Vec<String>,
    pub formats: Vec<Option<SasFormat>>,
    /// SAS 服务端返回的格式化文本（按列存储；仅对自定义或本地未覆盖的格式列填充）。
    pub formatted_columns: Vec<Option<Vec<Box<str>>>>,
    pub columns: Vec<Vec<Cell>>,
    pub rows: usize,
    pub truncated: bool,
}

impl Dataset {
    #[allow(dead_code)]
    pub fn qualified_name(&self) -> String {
        if self.lib.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.lib, self.name)
        }
    }

    pub fn formatted_cell(&self, col_ix: usize, row_ix: usize) -> Option<&str> {
        self.formatted_columns
            .get(col_ix)
            .and_then(Option::as_deref)
            .and_then(|col| col.get(row_ix))
            .map(Box::as_ref)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompareRequest {
    pub base_lib: String,
    pub base_name: String,
    pub comp_lib: String,
    pub comp_name: String,
    pub keys: Vec<String>,
    pub tolerance: f64,
}

impl CompareRequest {
    pub fn base_label(&self) -> String {
        format!("{}.{}", self.base_lib, self.base_name)
    }

    pub fn comp_label(&self) -> String {
        format!("{}.{}", self.comp_lib, self.comp_name)
    }

    pub fn same_pair(&self, other: &Self) -> bool {
        self.base_lib.eq_ignore_ascii_case(&other.base_lib)
            && self.base_name.eq_ignore_ascii_case(&other.base_name)
            && self.comp_lib.eq_ignore_ascii_case(&other.comp_lib)
            && self.comp_name.eq_ignore_ascii_case(&other.comp_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridPane {
    Unified,
    SplitLeft,
    SplitRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlignedRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub diff: RowDiff,
}

#[derive(Clone, Debug)]
pub struct AlignedColumn {
    pub name: String,
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub diff: ColumnDiff,
    pub changed_cells: usize,
}

fn hash_cell(cell: &Cell, state: &mut impl std::hash::Hasher) {
    use std::hash::Hash as _;
    match cell {
        Cell::Number(v) => {
            0u8.hash(state);
            let bits = if *v == 0.0 {
                0.0_f64.to_bits()
            } else {
                v.to_bits()
            };
            bits.hash(state);
        }
        Cell::Text(s) => {
            1u8.hash(state);
            s.hash(state);
        }
        Cell::Bytes(b) => {
            2u8.hash(state);
            b.hash(state);
        }
        Cell::Missing(t) => {
            3u8.hash(state);
            t.hash(state);
        }
    }
}

pub fn parse_numeric_tolerance(raw: &str) -> Result<f64, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let value = trimmed
        .parse::<f64>()
        .map_err(|_| "请输入有效数字（如 0.000001 或 1e-6）")?;
    if !value.is_finite() {
        return Err("精度必须是有限数值");
    }
    if value < 0.0 {
        return Err("精度不能为负数");
    }
    Ok(value)
}

pub fn cells_equal(left: &Cell, right: &Cell, tolerance: f64) -> bool {
    match (left, right) {
        (Cell::Number(a), Cell::Number(b)) => {
            a == b || (tolerance > 0.0 && a.is_finite() && b.is_finite() && (a - b).abs() < tolerance)
        }
        _ => left == right,
    }
}

const FULL_PAGE_SIZE: usize = 10;
const FULL_CANCELLED: &str = "比较已取消";
pub const FULL_CANCELLED_MSG: &str = FULL_CANCELLED;
const FULL_CORRUPT: &str = "差异临时文件内容损坏";
const FULL_KIND_CHANGED: u8 = 0;
const FULL_KIND_LEFT_ROW_CELL: u8 = 1;
const FULL_KIND_RIGHT_ROW_CELL: u8 = 2;
const FULL_KIND_LEFT_COLUMN_CELL: u8 = 3;
const FULL_KIND_RIGHT_COLUMN_CELL: u8 = 4;
const FULL_KIND_LEFT_ROW: u8 = 5;
const FULL_KIND_RIGHT_ROW: u8 = 6;
const FULL_KIND_LEFT_COLUMN: u8 = 7;
const FULL_KIND_RIGHT_COLUMN: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct FullReportMetrics {
    pub left_rows: usize,
    pub right_rows: usize,
    pub common_visible_cols: usize,
    pub left_only_cols: usize,
    pub right_only_cols: usize,
    pub keys: Vec<String>,
    pub hidden_columns: Vec<String>,
    pub tolerance: f64,
    pub diff_total: usize,
    pub changed_cells: usize,
    pub left_only_rows: usize,
    pub right_only_rows: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuickDiffMetrics {
    pub left_rows: usize,
    pub right_rows: usize,
    pub left_truncated: bool,
    pub right_truncated: bool,
    pub common_visible_cols: usize,
    pub left_only_cols: usize,
    pub right_only_cols: usize,
    pub keys: Vec<String>,
    pub hidden_columns: Vec<String>,
    pub tolerance: f64,
    pub diff_total: usize,
    pub changed_cells: usize,
    pub left_only_rows: usize,
    pub right_only_rows: usize,
    pub has_visible_shared_columns: bool,
}

pub(crate) struct FullOptions {
    pub hidden: HashSet<String>,
    // 仅当前视图持有强引用；无需等 SAS 命令队列处理取消。
    pub active: std::sync::Weak<()>,
}

#[derive(Clone, Debug)]
pub struct FullReport {
    store: Arc<Mutex<FullReportStore>>,
    page_count: usize,
    summary: String,
    metrics: FullReportMetrics,
    pub(crate) columns: Arc<[(String, bool)]>, // 列名、是否两表共有（包括隐藏列）
}

#[derive(Debug)]
struct FullReportStore {
    data: File,
    offsets: File,
}

impl FullReport {
    pub(crate) fn for_request(mut self, req: &CompareRequest) -> Self {
        self.summary.insert_str(0, &format!("全量 QC · 左表 {} / 右表 {}\n", req.base_label(), req.comp_label()));
        self
    }

    pub fn summary(&self) -> String {
        self.summary.clone()
    }

    pub fn metrics(&self) -> &FullReportMetrics {
        &self.metrics
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn page(&self, index: usize) -> Result<Vec<String>, String> {
        if index >= self.page_count {
            return Err(format!(
                "页码超出范围：{index}（共 {} 页，页码从 0 开始）",
                self.page_count
            ));
        }
        let mut store = self
            .store
            .lock()
            .map_err(|_| "差异存储锁不可用".to_string())?;
        read_full_page_lines(&mut store, self.page_count, index)
    }

    pub fn export(&self, path: &std::path::Path) -> Result<(), String> {
        let mut store = self
            .store
            .lock()
            .map_err(|_| "差异存储锁不可用".to_string())?;
        let exists = || format!("导出失败：目标文件已存在，不覆盖：{}", path.display());
        if path.exists() { return Err(exists()); }
        // 只发布完整报告；导出期间同名文件被创建时也不能覆盖。
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir)
            .map_err(|e| format!("导出失败：无法创建临时文件: {e}"))?;
        let mut output = std::io::BufWriter::new(&mut file);
        output
            .write_all(self.summary.as_bytes())
            .map_err(|error| format!("导出失败：写入摘要失败: {error}"))?;
        output
            .write_all("\n差异明细:\n".as_bytes())
            .map_err(|error| format!("导出失败：写入明细标题失败: {error}"))?;
        if self.page_count == 0 {
            output
                .write_all("（无差异条目，比较范围见摘要）\n".as_bytes())
                .map_err(|error| format!("导出失败：写入差异明细失败: {error}"))?;
        } else {
            for index in 0..self.page_count {
                let lines = read_full_page_lines(&mut store, self.page_count, index)
                    .map_err(|error| format!("导出失败：{error}"))?;
                for (offset, line) in lines.iter().enumerate() {
                    let sequence = index * FULL_PAGE_SIZE + offset + 1;
                    output
                        .write_all(format!("{sequence}. {line}\n").as_bytes())
                        .map_err(|error| format!("导出失败：写入差异明细失败: {error}"))?;
                }
            }
        }
        output
            .flush()
            .map_err(|error| format!("导出失败：刷新文件失败: {error}"))?;
        drop(output);
        file.as_file().sync_all().map_err(|e| format!("导出失败：同步文件失败: {e}"))?;
        file.persist_noclobber(path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists { exists() }
            else { format!("导出失败：无法保存 {}: {e}", path.display()) }
        })?;
        Ok(())
    }
}

#[derive(Debug)]
struct FullDiffRecord {
    kind: u8,
    left_row: u64,
    right_row: u64,
    column: String,
    left_value: Option<String>,
    right_value: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct FullDiffCounts {
    total: usize,
    changed: usize,
    left_only_row: usize,
    right_only_row: usize,
    left_only_column: usize,
    right_only_column: usize,
}

fn encode_full_bytes(buffer: &mut Vec<u8>, bytes: &[u8]) {
    buffer.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    buffer.extend_from_slice(bytes);
}

fn encode_full_opt_string(buffer: &mut Vec<u8>, value: &Option<String>) {
    match value {
        Some(value) => {
            buffer.push(1);
            encode_full_bytes(buffer, value.as_bytes());
        }
        None => buffer.push(0),
    }
}

fn encode_full_record(buffer: &mut Vec<u8>, record: &FullDiffRecord) {
    buffer.clear();
    buffer.push(record.kind);
    buffer.extend_from_slice(&record.left_row.to_le_bytes());
    buffer.extend_from_slice(&record.right_row.to_le_bytes());
    encode_full_bytes(buffer, record.column.as_bytes());
    encode_full_opt_string(buffer, &record.left_value);
    encode_full_opt_string(buffer, &record.right_value);
}

struct FullByteCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> FullByteCursor<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| FULL_CORRUPT.to_string())?;
        if end > self.bytes.len() {
            return Err(FULL_CORRUPT.to_string());
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let bytes = self.take(1)?;
        Ok(bytes[0])
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        let bytes = self.take(8)?;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    fn read_string(&mut self) -> Result<String, String> {
        let len = usize::try_from(self.read_u64()?).map_err(|_| FULL_CORRUPT.to_string())?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(|value| value.to_string())
            .map_err(|_| FULL_CORRUPT.to_string())
    }

    fn read_opt_string(&mut self) -> Result<Option<String>, String> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_string()?)),
            _ => Err(FULL_CORRUPT.to_string()),
        }
    }
}

fn decode_full_record(cursor: &mut FullByteCursor<'_>) -> Result<FullDiffRecord, String> {
    let kind = cursor.read_u8()?;
    if kind > FULL_KIND_RIGHT_COLUMN {
        return Err(FULL_CORRUPT.to_string());
    }
    let left_row = cursor.read_u64()?;
    let right_row = cursor.read_u64()?;
    let column = cursor.read_string()?;
    let left_value = cursor.read_opt_string()?;
    let right_value = cursor.read_opt_string()?;
    Ok(FullDiffRecord {
        kind,
        left_row,
        right_row,
        column,
        left_value,
        right_value,
    })
}

fn read_full_page_lines(
    store: &mut FullReportStore,
    page_count: usize,
    index: usize,
) -> Result<Vec<String>, String> {
    if index >= page_count {
        return Err(format!(
            "页码超出范围：{index}（共 {page_count} 页，页码从 0 开始）"
        ));
    }
    let offset_pos = (index as u64)
        .checked_mul(8)
        .ok_or_else(|| "差异分页偏移定位失败".to_string())?;
    let mut raw = [0u8; 16];
    store
        .offsets
        .seek(SeekFrom::Start(offset_pos))
        .map_err(|error| format!("读取差异分页偏移失败: {error}"))?;
    store
        .offsets
        .read_exact(&mut raw)
        .map_err(|error| format!("读取差异分页偏移失败: {error}"))?;
    let mut start_bytes = [0u8; 8];
    start_bytes.copy_from_slice(&raw[..8]);
    let mut end_bytes = [0u8; 8];
    end_bytes.copy_from_slice(&raw[8..]);
    let start = u64::from_le_bytes(start_bytes);
    let end = u64::from_le_bytes(end_bytes);
    if end < start {
        return Err(FULL_CORRUPT.to_string());
    }
    let len = usize::try_from(end - start).map_err(|_| FULL_CORRUPT.to_string())?;
    let mut bytes = vec![0u8; len];
    store
        .data
        .seek(SeekFrom::Start(start))
        .map_err(|error| format!("读取差异临时文件失败: {error}"))?;
    store
        .data
        .read_exact(&mut bytes)
        .map_err(|error| format!("读取差异临时文件失败: {error}"))?;
    let mut output = Vec::new();
    let mut cursor = FullByteCursor {
        bytes: &bytes,
        pos: 0,
    };
    while cursor.pos < cursor.bytes.len() {
        let record = decode_full_record(&mut cursor)?;
        output.push(format_full_record(&record));
    }
    Ok(output)
}

fn format_full_record(record: &FullDiffRecord) -> String {
    let left_value = record.left_value.as_deref().unwrap_or("（无）");
    let right_value = record.right_value.as_deref().unwrap_or("（无）");
    match record.kind {
        FULL_KIND_CHANGED => format!(
            "变更 | 左行 {} | 右行 {} | 列 {} | 左值 {} | 右值 {}",
            record.left_row, record.right_row, record.column, left_value, right_value
        ),
        FULL_KIND_LEFT_ROW_CELL => format!(
            "仅左表行 | 左行 {} | 列 {} | 左值 {} | 右值 {}",
            record.left_row, record.column, left_value, right_value
        ),
        FULL_KIND_RIGHT_ROW_CELL => format!(
            "仅右表行 | 右行 {} | 列 {} | 左值 {} | 右值 {}",
            record.right_row, record.column, left_value, right_value
        ),
        FULL_KIND_LEFT_COLUMN_CELL => format!(
            "仅左表列 | 左行 {} | 右行 {} | 列 {} | 左值 {} | 右值 {}",
            record.left_row, record.right_row, record.column, left_value, right_value
        ),
        FULL_KIND_RIGHT_COLUMN_CELL => format!(
            "仅右表列 | 左行 {} | 右行 {} | 列 {} | 左值 {} | 右值 {}",
            record.left_row, record.right_row, record.column, left_value, right_value
        ),
        FULL_KIND_LEFT_ROW => format!("仅左表行 | 左行 {} | 无可见列值", record.left_row),
        FULL_KIND_RIGHT_ROW => format!("仅右表行 | 右行 {} | 无可见列值", record.right_row),
        FULL_KIND_LEFT_COLUMN => format!("仅左表列 | 列 {} | 左表无数据行", record.column),
        FULL_KIND_RIGHT_COLUMN => format!("仅右表列 | 列 {} | 右表无数据行", record.column),
        _ => "未知差异类型".to_string(),
    }
}

struct FullReportWriter {
    data: std::io::BufWriter<File>,
    offsets: std::io::BufWriter<File>,
    data_len: u64,
    total: usize,
    page_count: usize,
    counts: FullDiffCounts,
    buffer: Vec<u8>,
}

impl FullReportWriter {
    fn new() -> Result<Self, String> {
        let data = tempfile::tempfile().map_err(|e| format!("创建差异临时文件失败: {e}"))?;
        let offsets = tempfile::tempfile().map_err(|e| format!("创建分页偏移临时文件失败: {e}"))?;
        Ok(Self {
            data: std::io::BufWriter::with_capacity(128 * 1024, data),
            offsets: std::io::BufWriter::new(offsets),
            data_len: 0,
            total: 0,
            page_count: 0,
            counts: FullDiffCounts::default(),
            buffer: Vec::new(),
        })
    }

    fn push(&mut self, record: FullDiffRecord) -> Result<(), String> {
        if self.total % FULL_PAGE_SIZE == 0 {
            self.offsets
                .write_all(&self.data_len.to_le_bytes())
                .map_err(|e| format!("写入差异分页偏移失败: {e}"))?;
            self.page_count += 1;
        }
        encode_full_record(&mut self.buffer, &record);
        self.data
            .write_all(&self.buffer)
            .map_err(|e| format!("写入差异临时文件失败: {e}"))?;
        self.data_len += self.buffer.len() as u64;
        self.total += 1;
        self.counts.total += 1;
        match record.kind {
            FULL_KIND_CHANGED => self.counts.changed += 1,
            FULL_KIND_LEFT_ROW_CELL | FULL_KIND_LEFT_ROW => self.counts.left_only_row += 1,
            FULL_KIND_RIGHT_ROW_CELL | FULL_KIND_RIGHT_ROW => self.counts.right_only_row += 1,
            FULL_KIND_LEFT_COLUMN_CELL | FULL_KIND_LEFT_COLUMN => {
                self.counts.left_only_column += 1
            }
            FULL_KIND_RIGHT_COLUMN_CELL | FULL_KIND_RIGHT_COLUMN => {
                self.counts.right_only_column += 1
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(File, File, usize, FullDiffCounts), String> {
        self.offsets
            .write_all(&self.data_len.to_le_bytes())
            .map_err(|e| format!("写入差异分页偏移失败: {e}"))?;
        self.data
            .flush()
            .map_err(|e| format!("刷新差异临时文件失败: {e}"))?;
        self.offsets
            .flush()
            .map_err(|e| format!("刷新分页偏移临时文件失败: {e}"))?;
        let Self {
            data,
            offsets,
            page_count,
            counts,
            ..
        } = self;
        Ok((data.into_parts().0, offsets.into_parts().0, page_count, counts))
    }
}

#[derive(Clone, Debug)]
struct FullColumnInfo {
    name: String,
    left: Option<usize>,
    right: Option<usize>,
}

#[derive(Clone, Copy)]
enum FullSide {
    Left,
    Right,
}

impl FullSide {
    fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Left => "左表",
            Self::Right => "右表",
        }
    }
}

struct FullIndexedRow {
    cells: Vec<Cell>,
    row_no: u64,
}

struct FullKeyedRow {
    row: FullIndexedRow,
    key: Vec<Cell>,
}

fn full_push_record(
    writer: &mut FullReportWriter,
    kind: u8,
    left_row: u64,
    right_row: u64,
    column: &str,
    left: Option<&Cell>,
    right: Option<&Cell>,
) -> Result<(), String> {
    // 文本加引号并转义换行，区分 "1" 和 1、"." 和缺失值，导出时每条差异只占一行。
    let value = |cell: &Cell| match cell {
        Cell::Text(text) => format!("{text:?}"),
        _ => cell.display(),
    };
    writer.push(FullDiffRecord {
        kind,
        left_row,
        right_row,
        column: column.to_string(),
        left_value: left.map(value),
        right_value: right.map(value),
    })
}

fn full_compare_paired_rows(
    left_row: &FullIndexedRow,
    right_row: &FullIndexedRow,
    common: &[(usize, usize, String)],
    left_only: &[(usize, String)],
    right_only: &[(usize, String)],
    tolerance: f64,
    writer: &mut FullReportWriter,
) -> Result<(), String> {
    for (left_col, right_col, column_name) in common {
        let left_cell = &left_row.cells[*left_col];
        let right_cell = &right_row.cells[*right_col];
        if !cells_equal(left_cell, right_cell, tolerance) {
            full_push_record(
                writer,
                FULL_KIND_CHANGED,
                left_row.row_no,
                right_row.row_no,
                column_name,
                Some(left_cell),
                Some(right_cell),
            )?;
        }
    }
    for (left_col, column_name) in left_only {
        let left_cell = &left_row.cells[*left_col];
        full_push_record(
            writer,
            FULL_KIND_LEFT_COLUMN_CELL,
            left_row.row_no,
            right_row.row_no,
            column_name,
            Some(left_cell),
            None,
        )?;
    }
    for (right_col, column_name) in right_only {
        let right_cell = &right_row.cells[*right_col];
        full_push_record(
            writer,
            FULL_KIND_RIGHT_COLUMN_CELL,
            left_row.row_no,
            right_row.row_no,
            column_name,
            None,
            Some(right_cell),
        )?;
    }
    Ok(())
}

fn full_emit_left_only_row(
    row: &FullIndexedRow,
    left_visible: &[(usize, String)],
    writer: &mut FullReportWriter,
) -> Result<(), String> {
    if left_visible.is_empty() {
        full_push_record(
            writer,
            FULL_KIND_LEFT_ROW,
            row.row_no,
            0,
            "",
            None,
            None,
        )?;
        return Ok(());
    }
    for (left_col, column_name) in left_visible {
        let left_cell = &row.cells[*left_col];
        full_push_record(
            writer,
            FULL_KIND_LEFT_ROW_CELL,
            row.row_no,
            0,
            column_name,
            Some(left_cell),
            None,
        )?;
    }
    Ok(())
}

fn full_emit_right_only_row(
    row: &FullIndexedRow,
    right_visible: &[(usize, String)],
    writer: &mut FullReportWriter,
) -> Result<(), String> {
    if right_visible.is_empty() {
        full_push_record(
            writer,
            FULL_KIND_RIGHT_ROW,
            0,
            row.row_no,
            "",
            None,
            None,
        )?;
        return Ok(());
    }
    for (right_col, column_name) in right_visible {
        let right_cell = &row.cells[*right_col];
        full_push_record(
            writer,
            FULL_KIND_RIGHT_ROW_CELL,
            0,
            row.row_no,
            column_name,
            None,
            Some(right_cell),
        )?;
    }
    Ok(())
}

fn full_emit_zero_row_column_markers(
    counts: &[usize; 2],
    left_only: &[(usize, String)],
    right_only: &[(usize, String)],
    writer: &mut FullReportWriter,
) -> Result<(), String> {
    if counts[0] == 0 {
        for (_, column_name) in left_only {
            full_push_record(
                writer,
                FULL_KIND_LEFT_COLUMN,
                0,
                0,
                column_name,
                None,
                None,
            )?;
        }
    }
    if counts[1] == 0 {
        for (_, column_name) in right_only {
            full_push_record(
                writer,
                FULL_KIND_RIGHT_COLUMN,
                0,
                0,
                column_name,
                None,
                None,
            )?;
        }
    }
    Ok(())
}

fn pull_full_plain<I, P>(
    iter: &mut I,
    side: FullSide,
    expected_cols: usize,
    counts: &mut [usize; 2],
    progress: &mut P,
) -> Result<Option<FullIndexedRow>, String>
where
    I: Iterator<Item = Result<Vec<Cell>, String>>,
    P: FnMut(usize, usize) -> bool,
{
    let cells = match iter.next() {
        None => return Ok(None),
        Some(Err(message)) => {
            return Err(format!(
                "读取{}第 {} 行失败: {message}",
                side.label(),
                counts[side.index()] + 1
            ));
        }
        Some(Ok(cells)) => cells,
    };
    counts[side.index()] += 1;
    if !progress(counts[0], counts[1]) {
        return Err(FULL_CANCELLED.to_string());
    }
    let row_no = counts[side.index()] as u64;
    if cells.len() != expected_cols {
        return Err(format!(
            "{}第 {row_no} 行列数 {} 与列名数 {expected_cols} 不一致",
            side.label(),
            cells.len()
        ));
    }
    Ok(Some(FullIndexedRow { cells, row_no }))
}

fn full_key_cell_missing(cell: &Cell) -> bool {
    match cell {
        Cell::Missing(_) => true,
        Cell::Text(value) => value.trim_matches(' ').is_empty(),
        Cell::Bytes(value) => value.is_empty(),
        Cell::Number(_) => false,
    }
}

fn full_cell_rank(cell: &Cell) -> u8 {
    match cell {
        Cell::Number(_) => 0,
        Cell::Text(_) => 1,
        Cell::Bytes(_) => 2,
        Cell::Missing(_) => 3,
    }
}

fn full_compare_cell_exact(left: &Cell, right: &Cell) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    match (left, right) {
        (Cell::Number(left), Cell::Number(right)) => left.total_cmp(right),
        (Cell::Text(left), Cell::Text(right)) => left.cmp(right),
        (Cell::Bytes(left), Cell::Bytes(right)) => left.cmp(right),
        (Cell::Missing(left), Cell::Missing(right)) => left.cmp(right),
        _ => full_cell_rank(left).cmp(&full_cell_rank(right)),
    }
}

fn full_compare_keys(left: &[Cell], right: &[Cell]) -> Ordering {
    for (left_cell, right_cell) in left.iter().zip(right.iter()) {
        let ordering = full_compare_cell_exact(left_cell, right_cell);
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left.len().cmp(&right.len())
}

fn pull_full_keyed<I, P>(
    iter: &mut I,
    side: FullSide,
    expected_cols: usize,
    key_cols: &[usize],
    counts: &mut [usize; 2],
    last_key: &mut Option<Vec<Cell>>,
    duplicate_rows: &mut usize,
    progress: &mut P,
) -> Result<Option<FullKeyedRow>, String>
where
    I: Iterator<Item = Result<Vec<Cell>, String>>,
    P: FnMut(usize, usize) -> bool,
{
    let cells = match iter.next() {
        None => return Ok(None),
        Some(Err(message)) => {
            return Err(format!(
                "读取{}第 {} 行失败: {message}",
                side.label(),
                counts[side.index()] + 1
            ));
        }
        Some(Ok(cells)) => cells,
    };
    counts[side.index()] += 1;
    if !progress(counts[0], counts[1]) {
        return Err(FULL_CANCELLED.to_string());
    }
    let row_no = counts[side.index()] as u64;
    if cells.len() != expected_cols {
        return Err(format!(
            "{}第 {row_no} 行列数 {} 与列名数 {expected_cols} 不一致",
            side.label(),
            cells.len()
        ));
    }
    let key: Vec<Cell> = key_cols.iter().map(|&col| cells[col].clone()).collect();
    if key.iter().any(full_key_cell_missing) {
        return Err(format!("{}第 {row_no} 行主键缺失", side.label()));
    }
    if let Some(previous) = last_key.as_ref() {
        match full_compare_keys(previous, &key) {
            Ordering::Greater => {
                return Err(format!(
                    "{}第 {row_no} 行主键乱序（两侧主键必须按升序排列）",
                    side.label()
                ));
            }
            Ordering::Equal => *duplicate_rows += 1,
            Ordering::Less => {}
        }
    }
    *last_key = Some(key.clone());
    Ok(Some(FullKeyedRow {
        row: FullIndexedRow { cells, row_no },
        key,
    }))
}

fn compare_full_unkeyed<I, J, P>(
    left: &mut I,
    right: &mut J,
    left_cols: usize,
    right_cols: usize,
    common: &[(usize, usize, String)],
    left_only: &[(usize, String)],
    right_only: &[(usize, String)],
    left_visible: &[(usize, String)],
    right_visible: &[(usize, String)],
    tolerance: f64,
    counts: &mut [usize; 2],
    progress: &mut P,
    writer: &mut FullReportWriter,
) -> Result<(), String>
where
    I: Iterator<Item = Result<Vec<Cell>, String>>,
    J: Iterator<Item = Result<Vec<Cell>, String>>,
    P: FnMut(usize, usize) -> bool,
{
    let mut left_done = false;
    let mut right_done = false;
    loop {
        let left_row = if left_done {
            None
        } else {
            let row = pull_full_plain(left, FullSide::Left, left_cols, counts, progress)?;
            if row.is_none() {
                left_done = true;
            }
            row
        };
        let right_row = if right_done {
            None
        } else {
            let row = pull_full_plain(right, FullSide::Right, right_cols, counts, progress)?;
            if row.is_none() {
                right_done = true;
            }
            row
        };
        match (left_row, right_row) {
            (None, None) => break,
            (Some(left_row), Some(right_row)) => {
                full_compare_paired_rows(
                    &left_row,
                    &right_row,
                    common,
                    left_only,
                    right_only,
                    tolerance,
                    writer,
                )?;
            }
            (Some(left_row), None) => {
                full_emit_left_only_row(&left_row, left_visible, writer)?;
            }
            (None, Some(right_row)) => {
                full_emit_right_only_row(&right_row, right_visible, writer)?;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compare_full_keyed<I, J, P>(
    left: &mut I,
    right: &mut J,
    left_cols: usize,
    right_cols: usize,
    key_left: &[usize],
    key_right: &[usize],
    common: &[(usize, usize, String)],
    left_only: &[(usize, String)],
    right_only: &[(usize, String)],
    left_visible: &[(usize, String)],
    right_visible: &[(usize, String)],
    tolerance: f64,
    counts: &mut [usize; 2],
    duplicates: &mut [usize; 2],
    progress: &mut P,
    writer: &mut FullReportWriter,
) -> Result<(), String>
where
    I: Iterator<Item = Result<Vec<Cell>, String>>,
    J: Iterator<Item = Result<Vec<Cell>, String>>,
    P: FnMut(usize, usize) -> bool,
{
    let mut last_left_key: Option<Vec<Cell>> = None;
    let mut last_right_key: Option<Vec<Cell>> = None;
    let mut current_left = pull_full_keyed(
        left,
        FullSide::Left,
        left_cols,
        key_left,
        counts,
        &mut last_left_key,
        &mut duplicates[0],
        progress,
    )?;
    let mut current_right = pull_full_keyed(
        right,
        FullSide::Right,
        right_cols,
        key_right,
        counts,
        &mut last_right_key,
        &mut duplicates[1],
        progress,
    )?;
    loop {
        let ordering = match (&current_left, &current_right) {
            (Some(left_row), Some(right_row)) => {
                Some(full_compare_keys(&left_row.key, &right_row.key))
            }
            _ => None,
        };
        match ordering {
            Some(Ordering::Less) => {
                if let Some(left_row) = current_left.take() {
                    full_emit_left_only_row(&left_row.row, left_visible, writer)?;
                }
                current_left = pull_full_keyed(
                    left,
                    FullSide::Left,
                    left_cols,
                    key_left,
                    counts,
                    &mut last_left_key,
                    &mut duplicates[0],
                    progress,
                )?;
            }
            Some(Ordering::Greater) => {
                if let Some(right_row) = current_right.take() {
                    full_emit_right_only_row(&right_row.row, right_visible, writer)?;
                }
                current_right = pull_full_keyed(
                    right,
                    FullSide::Right,
                    right_cols,
                    key_right,
                    counts,
                    &mut last_right_key,
                    &mut duplicates[1],
                    progress,
                )?;
            }
            Some(Ordering::Equal) => {
                let left_row = current_left.take();
                let right_row = current_right.take();
                if let (Some(left_row), Some(right_row)) = (left_row, right_row) {
                    full_compare_paired_rows(
                        &left_row.row,
                        &right_row.row,
                        common,
                        left_only,
                        right_only,
                        tolerance,
                        writer,
                    )?;
                }
                current_left = pull_full_keyed(
                    left,
                    FullSide::Left,
                    left_cols,
                    key_left,
                    counts,
                    &mut last_left_key,
                    &mut duplicates[0],
                    progress,
                )?;
                current_right = pull_full_keyed(
                    right,
                    FullSide::Right,
                    right_cols,
                    key_right,
                    counts,
                    &mut last_right_key,
                    &mut duplicates[1],
                    progress,
                )?;
            }
            None => break,
        }
    }
    while let Some(left_row) = current_left.take() {
        full_emit_left_only_row(&left_row.row, left_visible, writer)?;
        current_left = pull_full_keyed(
            left,
            FullSide::Left,
            left_cols,
            key_left,
            counts,
            &mut last_left_key,
            &mut duplicates[0],
            progress,
        )?;
    }
    while let Some(right_row) = current_right.take() {
        full_emit_right_only_row(&right_row.row, right_visible, writer)?;
        current_right = pull_full_keyed(
            right,
            FullSide::Right,
            right_cols,
            key_right,
            counts,
            &mut last_right_key,
            &mut duplicates[1],
            progress,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_full_summary(
    left_names: &[String],
    right_names: &[String],
    common_names: &[String],
    left_only_names: &[String],
    right_only_names: &[String],
    hidden_names: &[String],
    key_names: &[String],
    keyed: bool,
    tolerance: f64,
    left_rows: usize,
    right_rows: usize,
    counts: &FullDiffCounts,
    duplicates: [usize; 2],
) -> String {
    let list = |items: &[String]| -> String {
        if items.is_empty() {
            "（无）".to_string()
        } else {
            items.join(", ")
        }
    };
    let mut summary = String::new();
    summary.push_str("值比较结果（仅说明数据值比较，不判断元数据、类型、格式、标签或列顺序）\n");
    summary.push_str(&format!("左表行数: {left_rows}\n"));
    summary.push_str(&format!("右表行数: {right_rows}\n"));
    summary.push_str(&format!("左表列数: {}\n", left_names.len()));
    summary.push_str(&format!("右表列数: {}\n", right_names.len()));
    summary.push_str(&format!(
        "比较方式: {}\n",
        if keyed {
            "按主键升序流式归并"
        } else {
            "无主键，按物理行号逐行比较（不自动对齐）"
        }
    ));
    summary.push_str(&format!(
        "主键: {}\n",
        if keyed { list(key_names) } else { "（无）".to_string() }
    ));
    summary.push_str(&format!("数值容差: {tolerance}\n"));
    summary.push_str(&format!("应用列（共同可见）: {}\n", list(common_names)));
    summary.push_str(&format!("仅左表可见列: {}\n", list(left_only_names)));
    summary.push_str(&format!("仅右表可见列: {}\n", list(right_only_names)));
    summary.push_str(&format!("隐藏列（不参与比较）: {}\n", list(hidden_names)));
    summary.push_str(&format!("差异条目总数: {}\n", counts.total));
    summary.push_str(&format!(
        "差异分类（按条目，非去重行列数）: 值不同 {}；仅左表行 {}；仅右表行 {}；仅左表列 {}；仅右表列 {}\n",
        counts.changed,
        counts.left_only_row,
        counts.right_only_row,
        counts.left_only_column,
        counts.right_only_column
    ));
    if counts.total == 0 && common_names.is_empty() {
        summary.push_str("数据值: 无公共可见列，无法判断\n");
    } else if counts.total == 0 {
        summary.push_str("数据值: 未发现差异\n");
    } else {
        summary.push_str("数据值: 存在差异，明细见分页或导出文件\n");
    }
    if keyed {
        if duplicates[0] + duplicates[1] > 0 {
            summary.push_str(&format!(
                "重复主键提示: 左表 {} 行 / 右表 {} 行重复，已按出现顺序配对\n",
                duplicates[0], duplicates[1]
            ));
        } else {
            summary.push_str("重复主键提示: 无\n");
        }
    }
    if common_names.is_empty() {
        summary.push_str(
            "注意: 无公共可见列，无法比较共同列的单元格值；结果仅反映单侧列或单侧行差异\n",
        );
    }
    summary
}

pub fn compare_full(
    left_names: &[String],
    right_names: &[String],
    left: impl Iterator<Item = Result<Vec<Cell>, String>>,
    right: impl Iterator<Item = Result<Vec<Cell>, String>>,
    keys: &[String],
    hidden: &HashSet<String>,
    tolerance: f64,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> Result<FullReport, String> {
    let tolerance = if tolerance.is_finite() && tolerance > 0.0 {
        tolerance
    } else {
        0.0
    };
    let mut left_col_map: HashMap<String, usize> = HashMap::new();
    for (index, name) in left_names.iter().enumerate() {
        if name.trim().is_empty() || left_col_map.insert(name.to_ascii_uppercase(), index).is_some() {
            return Err(format!("左表列名为空或重复：{name}"));
        }
    }
    let mut right_col_map: HashMap<String, usize> = HashMap::new();
    for (index, name) in right_names.iter().enumerate() {
        if name.trim().is_empty() || right_col_map.insert(name.to_ascii_uppercase(), index).is_some() {
            return Err(format!("右表列名为空或重复：{name}"));
        }
    }
    let mut columns: Vec<FullColumnInfo> = left_names
        .iter()
        .enumerate()
        .map(|(index, name)| FullColumnInfo {
            name: name.clone(),
            left: Some(index),
            right: None,
        })
        .collect();
    for (index, name) in right_names.iter().enumerate() {
        let upper = name.to_ascii_uppercase();
        if let Some(&left_index) = left_col_map.get(&upper) {
            columns[left_index].right = Some(index);
        } else {
            columns.push(FullColumnInfo {
                name: name.clone(),
                left: None,
                right: Some(index),
            });
        }
    }
    let hidden_upper: HashSet<String> = hidden
        .iter()
        .map(|name| name.to_ascii_uppercase())
        .collect();
    let is_hidden = |name: &str| hidden_upper.contains(&name.to_ascii_uppercase());
    let mut common: Vec<(usize, usize, String)> = Vec::new();
    let mut left_only: Vec<(usize, String)> = Vec::new();
    let mut right_only: Vec<(usize, String)> = Vec::new();
    let mut hidden_names: Vec<String> = Vec::new();
    for column in &columns {
        if is_hidden(column.name.as_str()) {
            hidden_names.push(column.name.clone());
            continue;
        }
        match (column.left, column.right) {
            (Some(left_col), Some(right_col)) => {
                common.push((left_col, right_col, column.name.clone()));
            }
            (Some(left_col), None) => {
                left_only.push((left_col, column.name.clone()));
            }
            (None, Some(right_col)) => {
                right_only.push((right_col, column.name.clone()));
            }
            (None, None) => {}
        }
    }
    let left_visible: Vec<(usize, String)> = left_names
        .iter()
        .enumerate()
        .filter(|(_, name)| !is_hidden(name.as_str()))
        .map(|(index, name)| (index, name.clone()))
        .collect();
    let right_visible: Vec<(usize, String)> = right_names
        .iter()
        .enumerate()
        .filter(|(_, name)| !is_hidden(name.as_str()))
        .map(|(index, name)| (index, name.clone()))
        .collect();
    let common_names: Vec<String> = common.iter().map(|(_, _, name)| name.clone()).collect();
    let left_only_names: Vec<String> = left_only.iter().map(|(_, name)| name.clone()).collect();
    let right_only_names: Vec<String> = right_only.iter().map(|(_, name)| name.clone()).collect();
    let keyed = !keys.is_empty();
    let mut key_left_cols = Vec::with_capacity(keys.len());
    let mut key_right_cols = Vec::with_capacity(keys.len());
    let mut key_names = Vec::with_capacity(keys.len());
    for key in keys {
        let upper = key.to_ascii_uppercase();
        let left_col = left_col_map
            .get(&upper)
            .copied()
            .ok_or_else(|| format!("主键列缺失：左表不存在列 {key}"))?;
        let right_col = right_col_map
            .get(&upper)
            .copied()
            .ok_or_else(|| format!("主键列缺失：右表不存在列 {key}"))?;
        key_left_cols.push(left_col);
        key_right_cols.push(right_col);
        key_names.push(key.clone());
    }
    if !progress(0, 0) {
        return Err(FULL_CANCELLED.to_string());
    }
    let mut writer = FullReportWriter::new()?;
    let mut left = left;
    let mut right = right;
    let mut counts = [0usize; 2];
    let mut duplicates = [0usize; 2];
    if keyed {
        compare_full_keyed(
            &mut left,
            &mut right,
            left_names.len(),
            right_names.len(),
            &key_left_cols,
            &key_right_cols,
            &common,
            &left_only,
            &right_only,
            &left_visible,
            &right_visible,
            tolerance,
            &mut counts,
            &mut duplicates,
            &mut progress,
            &mut writer,
        )?;
    } else {
        compare_full_unkeyed(
            &mut left,
            &mut right,
            left_names.len(),
            right_names.len(),
            &common,
            &left_only,
            &right_only,
            &left_visible,
            &right_visible,
            tolerance,
            &mut counts,
            &mut progress,
            &mut writer,
        )?;
    }
    full_emit_zero_row_column_markers(&counts, &left_only, &right_only, &mut writer)?;
    let (data, offsets, page_count, diff_counts) = writer.finish()?;
    let summary = build_full_summary(
        left_names,
        right_names,
        &common_names,
        &left_only_names,
        &right_only_names,
        &hidden_names,
        &key_names,
        keyed,
        tolerance,
        counts[0],
        counts[1],
        &diff_counts,
        duplicates,
    );
    let metrics = FullReportMetrics {
        left_rows: counts[0],
        right_rows: counts[1],
        common_visible_cols: common_names.len(),
        left_only_cols: left_only_names.len(),
        right_only_cols: right_only_names.len(),
        keys: key_names.clone(),
        hidden_columns: hidden_names.clone(),
        tolerance,
        diff_total: diff_counts.total,
        changed_cells: diff_counts.changed,
        left_only_rows: diff_counts.left_only_row,
        right_only_rows: diff_counts.right_only_row,
    };
    Ok(FullReport {
        store: Arc::new(Mutex::new(FullReportStore { data, offsets })),
        page_count,
        summary,
        metrics,
        columns: columns.into_iter().map(|c| (c.name, c.left.is_some() && c.right.is_some())).collect(),
    })
}

fn rows_equal_on(
    left: &Dataset,
    right: &Dataset,
    lr: usize,
    rr: usize,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> bool {
    shared_cols
        .iter()
        .all(|&(lc, rc)| cells_equal(&left.columns[lc][lr], &right.columns[rc][rr], tolerance))
}

fn row_similarity_on(
    left: &Dataset,
    right: &Dataset,
    lr: usize,
    rr: usize,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> usize {
    shared_cols
        .iter()
        .filter(|&&(lc, rc)| cells_equal(&left.columns[lc][lr], &right.columns[rc][rr], tolerance))
        .count()
}

struct RowKey<'a> {
    data: &'a Dataset,
    columns: &'a [usize],
    row: usize,
}

impl RowKey<'_> {
    fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.columns.iter().map(|&col| &self.data.columns[col][self.row])
    }

    fn has_missing(&self) -> bool {
        self.cells().any(|cell| match cell {
            Cell::Missing(_) => true,
            Cell::Text(text) => text.is_empty(),
            Cell::Bytes(bytes) => bytes.is_empty(),
            Cell::Number(_) => false,
        })
    }
}

impl std::hash::Hash for RowKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for cell in self.cells() {
            hash_cell(cell, state);
        }
    }
}

impl PartialEq for RowKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cells().eq(other.cells())
    }
}

impl Eq for RowKey<'_> {}

fn assign_canonical_row_ids(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    left_range: Range<usize>,
    right_range: Range<usize>,
) -> (Vec<u32>, Vec<u32>) {
    let (lc, rc): (Vec<_>, Vec<_>) = shared_cols.iter().copied().unzip();
    let mut ids = HashMap::with_capacity(left_range.len());
    let left_ids = left_range
        .map(|row| {
            let next = ids.len() as u32;
            *ids.entry(RowKey {
                data: left,
                columns: &lc,
                row,
            })
            .or_insert(next)
        })
        .collect();
    let right_ids = right_range
        .map(|row| {
            ids.get(&RowKey {
                data: right,
                columns: &rc,
                row,
            })
            .copied()
            .unwrap_or(u32::MAX)
        })
        .collect();
    (left_ids, right_ids)
}

fn patience_anchors(
    left_ids: &[u32],
    right_ids: &[u32],
    l_range: Range<usize>,
    r_range: Range<usize>,
) -> Vec<(usize, usize)> {
    let mut left_pos: HashMap<u32, Option<usize>> = HashMap::new();
    for li in l_range {
        let id = left_ids[li];
        left_pos
            .entry(id)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(li));
    }

    let mut right_pos: HashMap<u32, Option<usize>> = HashMap::new();
    for ri in r_range {
        let id = right_ids[ri];
        if matches!(left_pos.get(&id), Some(Some(_))) {
            right_pos
                .entry(id)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(ri));
        }
    }

    let mut pairs: Vec<(usize, usize)> = right_pos
        .into_iter()
        .filter_map(|(id, r_opt)| {
            let ri = r_opt?;
            let li = (*left_pos.get(&id)?)?;
            Some((li, ri))
        })
        .collect();
    if pairs.is_empty() {
        return Vec::new();
    }
    pairs.sort_unstable_by_key(|&(li, _)| li);

    let k = pairs.len();
    let mut tails: Vec<usize> = Vec::with_capacity(k);
    let mut prev: Vec<Option<usize>> = vec![None; k];
    for i in 0..k {
        let r = pairs[i].1;
        let pos = tails.partition_point(|&idx| pairs[idx].1 < r);
        if pos > 0 {
            prev[i] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(i);
        } else {
            tails[pos] = i;
        }
    }

    let mut anchors = Vec::with_capacity(tails.len());
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        anchors.push(pairs[idx]);
        cur = prev[idx];
    }
    anchors.reverse();
    anchors
}

fn myers_matches(
    l_range: Range<usize>,
    r_range: Range<usize>,
    max_d: usize,
    eq: &impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let l0 = l_range.start;
    let r0 = r_range.start;
    let l_len = l_range.len();
    let r_len = r_range.len();
    if l_len == 0 || r_len == 0 {
        return Vec::new();
    }
    let limit = max_d.min(l_len + r_len);
    let offset = limit;
    let mut v = vec![0usize; 2 * limit + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut found_d: Option<usize> = None;

    'outer: for d in 0..=limit {
        if d > 0 {
            let prev_len = d - 1;
            trace.push(v[offset - prev_len..=offset + prev_len].to_vec());
        } else {
            trace.push(Vec::new());
        }
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let k_idx = (offset as isize + k) as usize;
            let mut x = if d == 0 {
                0
            } else if k == -d_i || (k != d_i && v[k_idx - 1] < v[k_idx + 1]) {
                v[k_idx + 1]
            } else {
                v[k_idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < l_len && y < r_len && eq(l0 + x, r0 + y) {
                x += 1;
                y += 1;
            }
            v[k_idx] = x;
            if x >= l_len && y >= r_len {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let Some(found_d) = found_d else {
        return Vec::new();
    };

    let mut matches = Vec::new();
    let mut x = l_len;
    let mut y = r_len;
    for d in (1..=found_d).rev() {
        let v_prev = &trace[d];
        let prev_center = (d - 1) as isize;
        let d_i = d as isize;
        let k = x as isize - y as isize;
        let prev_k = if k == -d_i
            || (k != d_i
                && v_prev[(k - 1 + prev_center) as usize]
                    < v_prev[(k + 1 + prev_center) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v_prev[(prev_k + prev_center) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            matches.push((l0 + x, r0 + y));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        matches.push((l0 + x, r0 + y));
    }
    matches.reverse();
    matches
}

fn pair_unmatched_hunk(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
    l_range: Range<usize>,
    r_range: Range<usize>,
    out: &mut Vec<AlignedRow>,
) {
    let l0 = l_range.start;
    let r0 = r_range.start;
    let m = l_range.len();
    let n = r_range.len();

    if m == 0 {
        for r in r_range {
            out.push(AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            });
        }
        return;
    }
    if n == 0 {
        for l in l_range {
            out.push(AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        return;
    }
    let paired = |lr, rr| AlignedRow {
        left: Some(lr),
        right: Some(rr),
        diff: if rows_equal_on(left, right, lr, rr, shared_cols, tolerance) {
            RowDiff::Same
        } else {
            RowDiff::Changed
        },
    };
    if m == n || m.saturating_mul(n) > 4096 {
        let common = m.min(n);
        for i in 0..common {
            out.push(paired(l0 + i, r0 + i));
        }
        for i in common..m {
            out.push(AlignedRow {
                left: Some(l0 + i),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        for j in common..n {
            out.push(AlignedRow {
                left: None,
                right: Some(r0 + j),
                diff: RowDiff::RightOnly,
            });
        }
        return;
    }

    let neg_inf = i64::MIN / 4;
    let cols = n + 1;
    let mut dp = vec![neg_inf; (m + 1) * cols];
    if m > n {
        for i in 0..=m {
            dp[i * cols + n] = 0;
        }
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                if m - i < n - j {
                    continue;
                }
                let sim =
                    row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
                let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
                let skip_score = if m - (i + 1) >= n - j {
                    dp[(i + 1) * cols + j]
                } else {
                    neg_inf
                };
                dp[i * cols + j] = pair_score.max(skip_score);
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            let sim = row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
            let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
            let skip_score = if m - (i + 1) >= n - j {
                dp[(i + 1) * cols + j]
            } else {
                neg_inf
            };
            if pair_score >= skip_score {
                out.push(paired(l0 + i, r0 + j));
                i += 1;
                j += 1;
            } else {
                out.push(AlignedRow {
                    left: Some(l0 + i),
                    right: None,
                    diff: RowDiff::LeftOnly,
                });
                i += 1;
            }
        }
        while i < m {
            out.push(AlignedRow {
                left: Some(l0 + i),
                right: None,
                diff: RowDiff::LeftOnly,
            });
            i += 1;
        }
    } else {
        for j in 0..=n {
            dp[m * cols + j] = 0;
        }
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                if n - j < m - i {
                    continue;
                }
                let sim =
                    row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
                let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
                let skip_score = if n - (j + 1) >= m - i {
                    dp[i * cols + (j + 1)]
                } else {
                    neg_inf
                };
                dp[i * cols + j] = pair_score.max(skip_score);
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            let sim = row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
            let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
            let skip_score = if n - (j + 1) >= m - i {
                dp[i * cols + (j + 1)]
            } else {
                neg_inf
            };
            if pair_score >= skip_score {
                out.push(paired(l0 + i, r0 + j));
                i += 1;
                j += 1;
            } else {
                out.push(AlignedRow {
                    left: None,
                    right: Some(r0 + j),
                    diff: RowDiff::RightOnly,
                });
                j += 1;
            }
        }
        while j < n {
            out.push(AlignedRow {
                left: None,
                right: Some(r0 + j),
                diff: RowDiff::RightOnly,
            });
            j += 1;
        }
    }
}

fn align_rows(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> Vec<AlignedRow> {
    if left.rows == 0 {
        return (0..right.rows)
            .map(|r| AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            })
            .collect();
    }
    if right.rows == 0 {
        return (0..left.rows)
            .map(|l| AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            })
            .collect();
    }
    if shared_cols.is_empty() {
        let common = left.rows.min(right.rows);
        let mut out = Vec::with_capacity(left.rows.max(right.rows));
        for i in 0..common {
            out.push(AlignedRow {
                left: Some(i),
                right: Some(i),
                diff: RowDiff::Same,
            });
        }
        for l in common..left.rows {
            out.push(AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        for r in common..right.rows {
            out.push(AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            });
        }
        return out;
    }

    let common = left.rows.min(right.rows);
    let prefix = (0..common)
        .take_while(|&i| rows_equal_on(left, right, i, i, shared_cols, tolerance))
        .count();
    let suffix = (0..common - prefix)
        .take_while(|&i| {
            rows_equal_on(
                left,
                right,
                left.rows - 1 - i,
                right.rows - 1 - i,
                shared_cols,
                tolerance,
            )
        })
        .count();
    let left_end = left.rows - suffix;
    let right_end = right.rows - suffix;
    let ids = (tolerance == 0.0
        && prefix < left_end
        && prefix < right_end
        && left_end - prefix <= u32::MAX as usize)
        .then(|| {
            assign_canonical_row_ids(left, right, shared_cols, prefix..left_end, prefix..right_end)
        });
    let eq = |lr: usize, rr: usize| -> bool {
        if let Some((left_ids, right_ids)) = &ids {
            left_ids[lr - prefix] == right_ids[rr - prefix]
        } else {
            rows_equal_on(left, right, lr, rr, shared_cols, tolerance)
        }
    };

    enum Work {
        Range(Range<usize>, Range<usize>, bool),
        Same(usize, usize),
        Hunk(Range<usize>, Range<usize>),
    }

    let mut stack = vec![Work::Range(prefix..left_end, prefix..right_end, true)];
    let mut out = Vec::with_capacity(left.rows.max(right.rows));
    out.extend((0..prefix).map(|i| AlignedRow {
        left: Some(i),
        right: Some(i),
        diff: RowDiff::Same,
    }));

    while let Some(item) = stack.pop() {
        match item {
            Work::Same(lr, rr) => out.push(AlignedRow {
                left: Some(lr),
                right: Some(rr),
                diff: RowDiff::Same,
            }),
            Work::Hunk(l_range, r_range) => {
                pair_unmatched_hunk(left, right, shared_cols, tolerance, l_range, r_range, &mut out);
            }
            Work::Range(mut l_range, mut r_range, try_patience) => {
                while l_range.start < l_range.end
                    && r_range.start < r_range.end
                    && eq(l_range.start, r_range.start)
                {
                    out.push(AlignedRow {
                        left: Some(l_range.start),
                        right: Some(r_range.start),
                        diff: RowDiff::Same,
                    });
                    l_range.start += 1;
                    r_range.start += 1;
                }

                let mut suffix_count = 0usize;
                while l_range.start < l_range.end
                    && r_range.start < r_range.end
                    && eq(l_range.end - 1, r_range.end - 1)
                {
                    l_range.end -= 1;
                    r_range.end -= 1;
                    suffix_count += 1;
                }
                for offset in (0..suffix_count).rev() {
                    stack.push(Work::Same(l_range.end + offset, r_range.end + offset));
                }

                if l_range.is_empty() || r_range.is_empty() {
                    if !l_range.is_empty() || !r_range.is_empty() {
                        stack.push(Work::Hunk(l_range, r_range));
                    }
                    continue;
                }

                if try_patience && let Some((left_ids, right_ids)) = &ids {
                    if right_ids[r_range.start - prefix..r_range.end - prefix]
                        .iter()
                        .all(|&id| id == u32::MAX)
                    {
                        stack.push(Work::Hunk(l_range, r_range));
                        continue;
                    }
                    let anchors = patience_anchors(
                        left_ids,
                        right_ids,
                        l_range.start - prefix..l_range.end - prefix,
                        r_range.start - prefix..r_range.end - prefix,
                    );
                    if !anchors.is_empty() {
                        let mut l_end = l_range.end;
                        let mut r_end = r_range.end;
                        for &(al, ar) in anchors.iter().rev() {
                            let (al, ar) = (al + prefix, ar + prefix);
                            if al + 1 < l_end || ar + 1 < r_end {
                                stack.push(Work::Range((al + 1)..l_end, (ar + 1)..r_end, true));
                            }
                            stack.push(Work::Same(al, ar));
                            l_end = al;
                            r_end = ar;
                        }
                        if l_range.start < l_end || r_range.start < r_end {
                            stack.push(Work::Range(l_range.start..l_end, r_range.start..r_end, true));
                        }
                        continue;
                    }
                }

                let max_d = if ids.is_some() { 1024 } else { 512 };
                let matches = myers_matches(l_range.clone(), r_range.clone(), max_d, &eq);
                if matches.is_empty() {
                    stack.push(Work::Hunk(l_range, r_range));
                } else {
                    let mut l_end = l_range.end;
                    let mut r_end = r_range.end;
                    for &(ml, mr) in matches.iter().rev() {
                        if ml + 1 < l_end || mr + 1 < r_end {
                            stack.push(Work::Hunk((ml + 1)..l_end, (mr + 1)..r_end));
                        }
                        stack.push(Work::Same(ml, mr));
                        l_end = ml;
                        r_end = mr;
                    }
                    if l_range.start < l_end || r_range.start < r_end {
                        stack.push(Work::Hunk(l_range.start..l_end, r_range.start..r_end));
                    }
                }
            }
        }
    }

    out.extend((0..suffix).map(|i| AlignedRow {
        left: Some(left_end + i),
        right: Some(right_end + i),
        diff: RowDiff::Same,
    }));
    out
}

#[derive(Default)]
struct KeyGroup {
    first_left: Option<usize>,
    extra_left: VecDeque<usize>,
    right_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct KeyReport {
    pub unavailable: Vec<String>,
    pub duplicate_groups: [usize; 2],
    pub first_repeat: [Option<usize>; 2],
    pub missing_rows: [usize; 2],
}

impl KeyReport {
    fn record_repeat(&mut self, side: usize, row: usize) {
        self.duplicate_groups[side] += 1;
        self.first_repeat[side].get_or_insert(row + 1);
    }

    pub fn warning(&self) -> Option<String> {
        if !self.unavailable.is_empty() {
            return Some(format!(
                "主键列缺失：{}，已改用自动对齐",
                self.unavailable.join(" + ")
            ));
        }
        let mut parts = Vec::new();
        let [left, right] = self.duplicate_groups;
        if left + right > 0 {
            parts.push(format!("重复键：左 {left} 组 / 右 {right} 组，按出现顺序配对"));
        }
        let [left, right] = self.missing_rows;
        if left + right > 0 {
            parts.push(format!("含缺失键：左 {left} 行 / 右 {right} 行"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn align_by_key(
    left: &Dataset,
    right: &Dataset,
    keys: &[(usize, usize)],
    report: &mut KeyReport,
) -> Vec<AlignedRow> {
    let (lc, rc): (Vec<_>, Vec<_>) = keys.iter().copied().unzip();
    let mut groups = HashMap::<RowKey<'_>, KeyGroup>::with_capacity(left.rows.max(right.rows));
    let mut rows = Vec::with_capacity(left.rows.max(right.rows));
    for row in 0..left.rows {
        let key = RowKey {
            data: left,
            columns: &lc,
            row,
        };
        report.missing_rows[0] += usize::from(key.has_missing());
        let group = groups.entry(key).or_default();
        if group.first_left.is_none() {
            group.first_left = Some(row);
        } else {
            if group.extra_left.is_empty() {
                report.record_repeat(0, row);
            }
            group.extra_left.push_back(row);
        }
        rows.push(AlignedRow {
            left: Some(row),
            right: None,
            diff: RowDiff::LeftOnly,
        });
    }
    for row in 0..right.rows {
        let key = RowKey {
            data: right,
            columns: &rc,
            row,
        };
        report.missing_rows[1] += usize::from(key.has_missing());
        let group = groups.entry(key).or_default();
        group.right_count += 1;
        if group.right_count == 2 {
            report.record_repeat(1, row);
        }
        if let Some(lr) = group.first_left.take().or_else(|| group.extra_left.pop_front()) {
            rows[lr].right = Some(row);
        } else {
            rows.push(AlignedRow {
                left: None,
                right: Some(row),
                diff: RowDiff::RightOnly,
            });
        }
    }
    rows
}

#[derive(Clone, Debug)]
pub struct Property {
    pub label: &'static str,
    pub values: [Option<String>; 2],
}

impl Property {
    fn new<T>(
        label: &'static str,
        sides: [Option<&T>; 2],
        get: impl Fn(&T) -> Option<String>,
    ) -> Self {
        Self {
            label,
            values: sides.map(|side| side.and_then(&get)),
        }
    }

    pub fn differs(&self) -> bool {
        self.values[0] != self.values[1]
    }
}

#[derive(Clone, Debug)]
pub struct VariableProperties {
    pub name: String,
    pub present: [bool; 2],
    pub fields: Vec<Property>,
}

impl VariableProperties {
    fn new(name: &str, sides: [Option<&ColumnMeta>; 2]) -> Self {
        let fields = vec![
            Property::new("变量名", sides, |c| Some(c.name.clone())),
            Property::new("位置", sides, |c| Some(c.varnum.to_string())),
            Property::new("类型", sides, |c| {
                Some(if c.is_numeric { "数值型" } else { "字符型" }.into())
            }),
            Property::new("长度（字节）", sides, |c| Some(c.length.to_string())),
            Property::new("标签", sides, |c| {
                (!c.label.is_empty()).then(|| c.label.clone())
            }),
            Property::new("格式", sides, |c| {
                (!c.format.is_empty()).then(|| c.format.clone())
            }),
        ];
        Self {
            name: name.to_owned(),
            present: sides.map(|s| s.is_some()),
            fields,
        }
    }

    pub fn differs(&self) -> bool {
        self.present[0] != self.present[1] || self.fields.iter().any(Property::differs)
    }
}

#[derive(Clone, Debug)]
pub struct MetadataReport {
    #[allow(dead_code)]
    pub present: [bool; 2],
    pub dataset: Vec<Property>,
    pub variables: Vec<VariableProperties>,
    pub changed_fields: usize,
    pub changed_variables: usize,
}

impl MetadataReport {
    fn new(left: &Dataset, right: &Dataset, columns: &[AlignedColumn]) -> Self {
        let sides = [left.metadata.as_ref(), right.metadata.as_ref()];
        let present = sides.map(|s| s.is_some());
        let non_empty = |s: &String| (!s.is_empty()).then(|| s.clone());
        let dataset = vec![
            Property::new("数据集名称", sides, |m| non_empty(&m.name)),
            Property::new("数据集标签", sides, |m| non_empty(&m.label)),
            Property::new("变量数", sides, |m| Some(m.column_count.to_string())),
            Property::new("观测数", sides, |m| Some(m.row_count.to_string())),
            Property::new("行长（字节）", sides, |m| {
                (m.row_length > 0).then(|| m.row_length.to_string())
            }),
            Property::new("压缩方式", sides, |m| non_empty(&m.compression)),
            Property::new("编码", sides, |m| non_empty(&m.encoding)),
            Property::new("创建时间", sides, |m| non_empty(&m.created)),
            Property::new("修改时间", sides, |m| non_empty(&m.modified)),
        ];
        let variables: Vec<_> = columns
            .iter()
            .filter_map(|col| {
                let pair = [
                    col.left.and_then(|i| left.variables.get(i)),
                    col.right.and_then(|i| right.variables.get(i)),
                ];
                pair.iter()
                    .any(Option::is_some)
                    .then(|| VariableProperties::new(&col.name, pair))
            })
            .collect();
        let (changed_fields, changed_variables) = if present == [true, true] {
            (
                dataset.iter().filter(|p| p.differs()).count(),
                variables.iter().filter(|v| v.differs()).count(),
            )
        } else {
            (0, 0)
        };
        Self {
            present,
            dataset,
            variables,
            changed_fields,
            changed_variables,
        }
    }

    pub fn has_changes(&self) -> bool {
        self.changed_fields > 0 || self.changed_variables > 0
    }
}

#[derive(Clone)]
pub struct DiffData {
    pub left: Arc<Dataset>,
    pub right: Arc<Dataset>,
    pub columns: Vec<AlignedColumn>,
    pub col_index_by_upper: HashMap<String, usize>,
    pub hidden_columns: HashSet<String>,
    pub keys: Vec<String>,
    pub key_report: KeyReport,
    pub properties: Arc<MetadataReport>,
    pub aligned_rows: Arc<Vec<AlignedRow>>,
    pub numeric_tolerance: f64,
    pub diff_count: usize,
    pub changed_cells: usize,
    pub left_only_rows: usize,
    pub right_only_rows: usize,
    pub changed_rows: usize,
    pub left_only_cols: usize,
    pub right_only_cols: usize,
    pub changed_cols: usize,
}

impl DiffData {
    #[cfg(test)]
    pub fn build(left: Dataset, right: Dataset) -> Self {
        Self::build_configured(left, right, 0.0, HashSet::new(), Vec::new())
    }

    pub fn build_configured(
        left: Dataset,
        right: Dataset,
        tolerance: f64,
        mut hidden: HashSet<String>,
        keys: Vec<String>,
    ) -> Self {
        let mut columns: Vec<_> = left
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| AlignedColumn {
                name: name.clone(),
                left: Some(index),
                right: None,
                diff: ColumnDiff::LeftOnly,
                changed_cells: 0,
            })
            .collect();
        let by_name: HashMap<_, _> = left
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.to_ascii_uppercase(), index))
            .collect();
        for (index, name) in right.names.iter().enumerate() {
            if let Some(&existing) = by_name.get(&name.to_ascii_uppercase()) {
                columns[existing].right = Some(index);
            } else {
                columns.push(AlignedColumn {
                    name: name.clone(),
                    left: None,
                    right: Some(index),
                    diff: ColumnDiff::RightOnly,
                    changed_cells: 0,
                });
            }
        }
        let col_index_by_upper: HashMap<String, usize> = columns
            .iter()
            .enumerate()
            .map(|(index, column)| (column.name.to_ascii_uppercase(), index))
            .collect();
        hidden.retain(|name| col_index_by_upper.contains_key(name));
        let keys: Vec<String> = keys.into_iter().map(|k| k.to_ascii_uppercase()).collect();
        let properties = Arc::new(MetadataReport::new(&left, &right, &columns));
        let mut data = Self {
            properties,
            left: Arc::new(left),
            right: Arc::new(right),
            columns,
            col_index_by_upper,
            hidden_columns: hidden,
            keys,
            key_report: KeyReport::default(),
            aligned_rows: Arc::default(),
            numeric_tolerance: tolerance.max(0.0),
            diff_count: 0,
            changed_cells: 0,
            left_only_rows: 0,
            right_only_rows: 0,
            changed_rows: 0,
            left_only_cols: 0,
            right_only_cols: 0,
            changed_cols: 0,
        };
        data.align_keys();
        data.recompute_diffs();
        data
    }

    fn shared_column(&self, upper: &str) -> Option<(usize, usize)> {
        let column = &self.columns[*self.col_index_by_upper.get(upper)?];
        Some((column.left?, column.right?))
    }

    fn align_keys(&mut self) {
        self.key_report = KeyReport::default();
        if self.keys.is_empty() {
            return;
        }
        let mut pairs = Vec::with_capacity(self.keys.len());
        for name in &self.keys {
            if let Some(pair) = self.shared_column(name) {
                pairs.push(pair);
            } else {
                self.key_report.unavailable.push(name.clone());
            }
        }
        if self.key_report.unavailable.is_empty() {
            self.aligned_rows =
                Arc::new(align_by_key(&self.left, &self.right, &pairs, &mut self.key_report));
        }
    }

    pub fn is_upper_hidden(&self, upper: &str) -> bool {
        self.hidden_columns.contains(upper)
    }

    pub fn hidden_column_count(&self) -> usize {
        self.hidden_columns.len()
    }

    pub fn visible_column_count(&self) -> usize {
        self.columns.len().saturating_sub(self.hidden_columns.len())
    }

    pub fn visible_col_indices(&self) -> Vec<usize> {
        self.columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (!self.is_upper_hidden(&c.name.to_ascii_uppercase())).then_some(i))
            .collect()
    }

    pub fn visible_row_indices(&self, only_diffs: bool) -> Vec<usize> {
        if !only_diffs {
            return (0..self.rows()).collect();
        }
        (0..self.rows())
            .filter(|&r| self.row_diff(r) != RowDiff::Same)
            .collect()
    }

    pub fn has_visible_shared_columns(&self) -> bool {
        self.visible_column_count() > self.left_only_cols + self.right_only_cols
    }

    pub fn metrics(&self) -> QuickDiffMetrics {
        let mut hidden_columns: Vec<String> = self.hidden_columns.iter().cloned().collect();
        hidden_columns.sort();
        let common_visible_cols = self
            .visible_column_count()
            .saturating_sub(self.left_only_cols + self.right_only_cols);
        let diff_total = if self.diff_count > 0 {
            self.diff_count
        } else {
            self.left_only_cols + self.right_only_cols + self.left_only_rows + self.right_only_rows
        };
        QuickDiffMetrics {
            left_rows: self.left.rows,
            right_rows: self.right.rows,
            left_truncated: self.left.truncated,
            right_truncated: self.right.truncated,
            common_visible_cols,
            left_only_cols: self.left_only_cols,
            right_only_cols: self.right_only_cols,
            keys: self.keys.clone(),
            hidden_columns,
            tolerance: self.numeric_tolerance,
            diff_total,
            changed_cells: self.changed_cells,
            left_only_rows: self.left_only_rows,
            right_only_rows: self.right_only_rows,
            has_visible_shared_columns: common_visible_cols > 0,
        }
    }

    pub fn partial_warning(&self) -> Option<String> {
        let scope = match (self.left.truncated, self.right.truncated) {
            (false, false) => return None,
            (true, false) => format!("左表前 {} 行", self.left.rows),
            (false, true) => format!("右表前 {} 行", self.right.rows),
            (true, true) => format!("左表前 {} 行、右表前 {} 行", self.left.rows, self.right.rows),
        };
        Some(format!("仅比较{scope}，结果不代表完整数据集"))
    }

    pub fn agreement_label(&self) -> Option<&'static str> {
        if self.left.truncated || self.right.truncated
            || !self.has_visible_shared_columns()
            || self.diff_count != 0
            || self.left_only_cols != 0
            || self.right_only_cols != 0
            || self.left_only_rows != 0
            || self.right_only_rows != 0
        {
            return None;
        }
        Some(match (self.hidden_column_count() > 0, self.numeric_tolerance > 0.0) {
            (true, true) => "可见列在数值容差内一致",
            (true, false) => "可见列一致",
            (false, true) => "数值容差内一致",
            (false, false) if self.properties.has_changes() || !self.keys.is_empty() => "数据值一致",
            (false, false) => "完全一致",
        })
    }

    pub fn configure(&mut self, mut hidden: HashSet<String>, keys: Vec<String>, tolerance: f64) {
        hidden.retain(|upper| self.col_index_by_upper.contains_key(upper));
        let keys: Vec<String> = keys.into_iter().map(|k| k.to_ascii_uppercase()).collect();
        if self.hidden_columns == hidden && self.keys == keys && self.numeric_tolerance == tolerance {
            return;
        }
        self.hidden_columns = hidden;
        self.numeric_tolerance = tolerance.max(0.0);
        if self.keys != keys {
            self.keys = keys;
            self.align_keys();
        }
        self.recompute_diffs();
    }

    pub fn recompute_diffs(&mut self) {
        let tolerance = self.numeric_tolerance;
        let shared_visible_cols: Vec<(usize, usize)> = self
            .columns
            .iter()
            .filter_map(|column| {
                if self.hidden_columns.contains(&column.name.to_ascii_uppercase()) {
                    return None;
                }
                match (column.left, column.right) {
                    (Some(lc), Some(rc)) => Some((lc, rc)),
                    _ => None,
                }
            })
            .collect();

        if self.keys.is_empty() || !self.key_report.unavailable.is_empty() {
            self.aligned_rows =
                Arc::new(align_rows(&self.left, &self.right, &shared_visible_cols, tolerance));
        } else {
            for row in Arc::make_mut(&mut self.aligned_rows) {
                if let (Some(lr), Some(rr)) = (row.left, row.right) {
                    row.diff = if rows_equal_on(
                        &self.left,
                        &self.right,
                        lr,
                        rr,
                        &shared_visible_cols,
                        tolerance,
                    ) {
                        RowDiff::Same
                    } else {
                        RowDiff::Changed
                    };
                }
            }
        }

        let mut left_only_rows = 0;
        let mut right_only_rows = 0;
        let mut changed_pairs = Vec::new();
        for row in self.aligned_rows.iter() {
            match row.diff {
                RowDiff::LeftOnly => left_only_rows += 1,
                RowDiff::RightOnly => right_only_rows += 1,
                RowDiff::Changed => changed_pairs.push((row.left.unwrap(), row.right.unwrap())),
                RowDiff::Same => {}
            }
        }

        let mut diff_count = 0;
        let mut changed_cells = 0;
        let mut left_only_cols = 0;
        let mut right_only_cols = 0;
        let mut changed_cols = 0;

        for column in &mut self.columns {
            if self.hidden_columns.contains(&column.name.to_ascii_uppercase()) {
                column.diff = ColumnDiff::Same;
                column.changed_cells = 0;
                continue;
            }
            match (column.left, column.right) {
                (Some(left_ix), Some(right_ix)) => {
                    let left_col = &self.left.columns[left_ix];
                    let right_col = &self.right.columns[right_ix];
                    let changed_on_common = changed_pairs
                        .iter()
                        .filter(|&&(lr, rr)| !cells_equal(&left_col[lr], &right_col[rr], tolerance))
                        .count();
                    column.changed_cells = changed_on_common;
                    column.diff = if changed_on_common > 0 {
                        changed_cols += 1;
                        ColumnDiff::Changed
                    } else {
                        ColumnDiff::Same
                    };
                    changed_cells += changed_on_common;
                    diff_count += changed_on_common + left_only_rows + right_only_rows;
                }
                (Some(_), None) => {
                    column.diff = ColumnDiff::LeftOnly;
                    column.changed_cells = self.left.rows;
                    left_only_cols += 1;
                    diff_count += self.left.rows;
                }
                (None, Some(_)) => {
                    column.diff = ColumnDiff::RightOnly;
                    column.changed_cells = self.right.rows;
                    right_only_cols += 1;
                    diff_count += self.right.rows;
                }
                (None, None) => {
                    column.diff = ColumnDiff::Same;
                    column.changed_cells = 0;
                }
            }
        }

        self.diff_count = diff_count;
        self.changed_cells = changed_cells;
        self.left_only_rows = left_only_rows;
        self.right_only_rows = right_only_rows;
        self.changed_rows = changed_pairs.len();
        self.left_only_cols = left_only_cols;
        self.right_only_cols = right_only_cols;
        self.changed_cols = changed_cols;
    }

    pub fn rows(&self) -> usize {
        self.aligned_rows.len()
    }

    pub fn row_diff(&self, row: usize) -> RowDiff {
        // 单侧列不参与行配对，但必须参与差异筛选、行高亮和定位。
        match self.aligned_rows.get(row) {
            Some(r) if r.diff == RowDiff::Same && self.left_only_cols + self.right_only_cols > 0 => RowDiff::Changed,
            Some(r) => r.diff,
            None => RowDiff::Same,
        }
    }

    pub fn row_gutter_label(&self, row: usize) -> String {
        match self.aligned_rows.get(row) {
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) if l == r => (l + 1).to_string(),
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) => format!("{}/{}", l + 1, r + 1),
            Some(AlignedRow {
                left: Some(l),
                right: None,
                ..
            }) => (l + 1).to_string(),
            Some(AlignedRow {
                left: None,
                right: Some(r),
                ..
            }) => (r + 1).to_string(),
            _ => (row + 1).to_string(),
        }
    }

    pub fn row_side_gutter_label(&self, row: usize, pane: GridPane) -> Option<String> {
        match pane {
            GridPane::Unified => Some(self.row_gutter_label(row)),
            GridPane::SplitLeft => self
                .aligned_rows
                .get(row)
                .and_then(|r| r.left)
                .map(|l| (l + 1).to_string()),
            GridPane::SplitRight => self
                .aligned_rows
                .get(row)
                .and_then(|r| r.right)
                .map(|r| (r + 1).to_string()),
        }
    }

    pub fn row_detail_label(&self, row: usize) -> String {
        match self.aligned_rows.get(row) {
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) if l == r => format!("第 {} 行", l + 1),
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) => format!("左第 {} 行 / 右第 {} 行", l + 1, r + 1),
            Some(AlignedRow {
                left: Some(l),
                right: None,
                ..
            }) => format!("左第 {} 行", l + 1),
            Some(AlignedRow {
                left: None,
                right: Some(r),
                ..
            }) => format!("右第 {} 行", r + 1),
            _ => format!("第 {} 行", row + 1),
        }
    }

    pub fn column_formats(&self, column: usize) -> (Option<&SasFormat>, Option<&SasFormat>) {
        let column = &self.columns[column];
        (
            column
                .left
                .and_then(|index| self.left.formats.get(index))
                .and_then(Option::as_ref),
            column
                .right
                .and_then(|index| self.right.formats.get(index))
                .and_then(Option::as_ref),
        )
    }

    pub fn column_format_specs(&self, column: usize) -> (Option<&str>, Option<&str>) {
        let column = &self.columns[column];
        (
            column
                .left
                .and_then(|index| self.left.variables.get(index))
                .map(|meta| meta.format.trim())
                .filter(|s| !s.is_empty()),
            column
                .right
                .and_then(|index| self.right.variables.get(index))
                .map(|meta| meta.format.trim())
                .filter(|s| !s.is_empty()),
        )
    }

    pub fn formatted_cells(&self, row: usize, column: usize) -> (Option<&str>, Option<&str>) {
        let Some(aligned) = self.aligned_rows.get(row) else {
            return (None, None);
        };
        let column = &self.columns[column];
        (
            column
                .left
                .zip(aligned.left)
                .and_then(|(col_ix, row_ix)| self.left.formatted_cell(col_ix, row_ix)),
            column
                .right
                .zip(aligned.right)
                .and_then(|(col_ix, row_ix)| self.right.formatted_cell(col_ix, row_ix)),
        )
    }

    pub fn formatted_side_value(&self, row: usize, column: usize, pane: GridPane) -> Option<String> {
        let (left, right) = self.cells(row, column);
        let (left_fmt, right_fmt) = self.column_formats(column);
        let (left_sas, right_sas) = self.formatted_cells(row, column);
        match pane {
            GridPane::SplitLeft | GridPane::Unified => {
                left.map(|cell| format_side_cell(cell, left_sas, left_fmt, None, None))
            }
            GridPane::SplitRight => {
                right.map(|cell| format_side_cell(cell, right_sas, right_fmt, None, None))
            }
        }
    }

    pub fn formatted_for(
        &self,
        row: usize,
        column: usize,
        diff: CellDiff,
        pane: Option<GridPane>,
    ) -> (Option<String>, Option<String>) {
        let (mut left, mut right) = self.cells(row, column);
        let (left_fmt, right_fmt) = self.column_formats(column);
        let (left_sas, right_sas) = self.formatted_cells(row, column);
        let need_both_for_disambig = diff == CellDiff::Changed && left.is_some() && right.is_some();
        if !need_both_for_disambig {
            match pane {
                Some(GridPane::SplitLeft) => right = None,
                Some(GridPane::SplitRight) => left = None,
                Some(GridPane::Unified) if diff == CellDiff::Same => right = None,
                _ => {}
            }
        }
        let mut left_str = left.map(|cell| {
            format_side_cell(
                cell,
                left_sas,
                left_fmt,
                if diff == CellDiff::Same { right_sas } else { None },
                if diff == CellDiff::Same { right_fmt } else { None },
            )
        });
        let mut right_str = right.map(|cell| {
            format_side_cell(
                cell,
                right_sas,
                right_fmt,
                if diff == CellDiff::Same { left_sas } else { None },
                if diff == CellDiff::Same { left_fmt } else { None },
            )
        });
        if diff == CellDiff::Changed
            && let (Some(lc), Some(rc)) = (left, right)
            && let (Some(ls), Some(rs)) = (&left_str, &right_str)
            && ls == rs
        {
            let l_raw = lc.display();
            let r_raw = rc.display();
            if l_raw != r_raw {
                left_str = Some(format!("{ls} ({l_raw})"));
                right_str = Some(format!("{rs} ({r_raw})"));
            }
        }
        (left_str, right_str)
    }

    pub fn cells(&self, row: usize, column: usize) -> (Option<&Cell>, Option<&Cell>) {
        let Some(aligned) = self.aligned_rows.get(row) else {
            return (None, None);
        };
        let column = &self.columns[column];
        (
            column
                .left
                .zip(aligned.left)
                .and_then(|(col_ix, row_ix)| self.left.columns[col_ix].get(row_ix)),
            column
                .right
                .zip(aligned.right)
                .and_then(|(col_ix, row_ix)| self.right.columns[col_ix].get(row_ix)),
        )
    }

    pub fn cell_diff(&self, row: usize, column: usize) -> CellDiff {
        match self.cells(row, column) {
            (Some(left), Some(right)) if cells_equal(left, right, self.numeric_tolerance) => {
                CellDiff::Same
            }
            (None, None) => CellDiff::Same,
            (Some(_), None) => CellDiff::LeftOnly,
            (None, Some(_)) => CellDiff::RightOnly,
            (Some(_), Some(_)) => CellDiff::Changed,
        }
    }

    pub fn diff_positions(&self, visible_rows: &[usize], visible_cols: &[usize]) -> Vec<(usize, usize)> {
        let mut hits = Vec::new();
        for &r in visible_rows {
            if self.row_diff(r) == RowDiff::Same {
                continue;
            }
            for &c in visible_cols {
                if self.cell_diff(r, c) != CellDiff::Same {
                    hits.push((r, c));
                }
            }
        }
        hits
    }

    #[cfg(test)]
    pub fn search_matches(&self, query: &str, rows: &[usize], cols: &[usize]) -> Vec<(usize, usize)> {
        self.search_until(query, rows, cols, || false)
    }

    pub fn search_until(
        &self,
        query: &str,
        visible_rows: &[usize],
        visible_cols: &[usize],
        cancelled: impl Fn() -> bool,
    ) -> Vec<(usize, usize)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let contains = |s: &str| s.contains(&needle)
            || ((!s.is_ascii() || s.bytes().any(|b| b.is_ascii_uppercase()))
                && s.to_lowercase().contains(&needle));
        let numeric_query = needle.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.'));
        // 仅对无格式列走快路径。自定义格式、日期及显示相同的不同值仍按界面文本搜索。
        let cols: Vec<_> = visible_cols.iter().map(|&c| {
            let col = &self.columns[c];
            let plain = |ds: &Dataset, ix: Option<usize>| ix.is_none_or(|i| {
                ds.formats.get(i).is_none_or(Option::is_none)
                    && ds.formatted_columns.get(i).is_none_or(Option::is_none)
            });
            (c, plain(&self.left, col.left) && plain(&self.right, col.right))
        }).collect();
        let matches_raw = |cell: &Cell| match cell {
            Cell::Number(n) if !numeric_query && n.is_finite() => false,
            Cell::Text(text) => contains(text),
            _ => contains(&cell.display()),
        };
        let mut hits = Vec::new();
        for &r in visible_rows {
            if cancelled() { return Vec::new(); }
            for &(c, plain) in &cols {
                let found = if plain {
                    let (left, right) = self.cells(r, c);
                    // 0 和 -0 数值相等，但左右两侧显示的字符串不同。
                    let same_display = match (left, right) {
                        (Some(Cell::Number(a)), Some(Cell::Number(b))) => a.to_bits() == b.to_bits(),
                        _ => left == right,
                    };
                    left.is_some_and(matches_raw) || (!same_display && right.is_some_and(matches_raw))
                } else {
                    let (l, right) = self.formatted_for(r, c, self.cell_diff(r, c), None);
                    l.as_deref().is_some_and(contains) || right.as_deref().is_some_and(contains)
                };
                if found {
                    hits.push((r, c));
                }
            }
        }
        hits
    }
}

pub fn is_invisible_tag_char(ch: char) -> bool {
    if ch == ' ' {
        return false;
    }
    if ch.is_control() || ch.is_whitespace() {
        return true;
    }
    matches!(
        ch as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE01EF
    )
}

pub fn invisible_hex(ch: char) -> String {
    let code = ch as u32;
    if code <= 0xFF {
        format!("{code:02X}X")
    } else if code <= 0xFFFF {
        format!("{code:04X}X")
    } else {
        format!("{code:X}X")
    }
}

pub fn diff_chars(left: &str, right: &str) -> (Vec<(char, bool)>, Vec<(char, bool)>) {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();

    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let m = a_mid.len();
    let n = b_mid.len();

    let mut left_out = Vec::with_capacity(a.len());
    let mut right_out = Vec::with_capacity(b.len());

    for &ch in &a[..prefix] {
        left_out.push((ch, false));
    }
    for &ch in &b[..prefix] {
        right_out.push((ch, false));
    }

    if m == 0 || n == 0 || m.saturating_mul(n) > 250_000 {
        for &ch in a_mid {
            left_out.push((ch, true));
        }
        for &ch in b_mid {
            right_out.push((ch, true));
        }
    } else {
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * cols + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            if a_mid[i] == b_mid[j] {
                left_out.push((a_mid[i], false));
                right_out.push((b_mid[j], false));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                left_out.push((a_mid[i], true));
                i += 1;
            } else {
                right_out.push((b_mid[j], true));
                j += 1;
            }
        }
        while i < m {
            left_out.push((a_mid[i], true));
            i += 1;
        }
        while j < n {
            right_out.push((b_mid[j], true));
            j += 1;
        }
    }

    for &ch in &a[a.len() - suffix..] {
        left_out.push((ch, false));
    }
    for &ch in &b[b.len() - suffix..] {
        right_out.push((ch, false));
    }

    (left_out, right_out)
}

#[derive(Debug, PartialEq, Eq)]
pub enum DetailSegment {
    Text {
        text: String,
        changed_ranges: Vec<Range<usize>>,
    },
    InvisibleTag {
        hex: String,
        changed: bool,
    },
    MissingTag {
        label: String,
        changed: bool,
    },
    CharHex {
        display: Option<String>,
        hex: String,
        changed: bool,
    },
}

pub struct DetailSide {
    pub type_label: &'static str,
    pub meta_hint: Option<String>,
    pub segments: Option<Vec<DetailSegment>>,
}

fn build_detail_hex_segments(chars: &[(char, bool)]) -> Vec<DetailSegment> {
    chars
        .iter()
        .map(|&(ch, changed)| {
            let display = if is_invisible_tag_char(ch) {
                None
            } else if ch == ' ' {
                Some("␣".to_owned())
            } else {
                Some(ch.to_string())
            };
            DetailSegment::CharHex {
                display,
                hex: invisible_hex(ch),
                changed,
            }
        })
        .collect()
}

fn build_detail_segments(chars: &[(char, bool)]) -> Vec<DetailSegment> {
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut changed_ranges: Vec<Range<usize>> = Vec::new();

    for &(ch, changed) in chars {
        if is_invisible_tag_char(ch) {
            if !text.is_empty() {
                segments.push(DetailSegment::Text {
                    text: std::mem::take(&mut text),
                    changed_ranges: std::mem::take(&mut changed_ranges),
                });
            }
            segments.push(DetailSegment::InvisibleTag {
                hex: invisible_hex(ch),
                changed,
            });
        } else {
            let start = text.len();
            text.push(ch);
            let end = text.len();
            if changed {
                if let Some(last) = changed_ranges.last_mut()
                    && last.end == start
                {
                    last.end = end;
                } else {
                    changed_ranges.push(start..end);
                }
            }
        }
    }

    if !text.is_empty() {
        segments.push(DetailSegment::Text {
            text,
            changed_ranges,
        });
    }

    segments
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DetailFormat<'a> {
    pub fmt: Option<&'a SasFormat>,
    pub sas_formatted: Option<&'a str>,
    pub spec: Option<&'a str>,
}

fn effective_sas_formatted<'a>(cell: &Cell, sas_fmt: Option<&'a str>) -> Option<&'a str> {
    let text = sas_fmt?;
    match cell {
        Cell::Missing(_) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "." {
                None
            } else {
                Some(text)
            }
        }
        _ => Some(text),
    }
}

fn format_side_cell(
    cell: &Cell,
    primary_sas: Option<&str>,
    primary_fmt: Option<&SasFormat>,
    fallback_sas: Option<&str>,
    fallback_fmt: Option<&SasFormat>,
) -> String {
    if let Some(s) = effective_sas_formatted(cell, primary_sas) {
        return s.to_owned();
    }
    if let Cell::Number(v) = cell
        && let Some(s) = primary_fmt.and_then(|f| f.format_number(*v))
    {
        return s;
    }
    if let Some(s) = effective_sas_formatted(cell, fallback_sas) {
        return s.to_owned();
    }
    if let Cell::Number(v) = cell
        && let Some(s) = fallback_fmt.and_then(|f| f.format_number(*v))
    {
        return s;
    }
    cell.display()
}

fn detail_text<'a>(
    cell: &'a Cell,
    df: DetailFormat<'a>,
) -> (Cow<'a, str>, &'static str, Option<String>) {
    let spec_str = df
        .spec
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| df.fmt.map(SasFormat::spec));
    if let Some(formatted) = effective_sas_formatted(cell, df.sas_formatted) {
        let type_label = match cell {
            Cell::Text(_) => "文本",
            Cell::Number(_) => "数值",
            Cell::Bytes(_) => "原始字节",
            Cell::Missing(Some(_)) => "特殊缺失值",
            Cell::Missing(None) => "缺失值",
        };
        let raw = cell.display();
        let meta_hint = if raw != formatted {
            Some(match spec_str {
                Some(spec) => format!("{spec} · 原始 {raw}"),
                None => format!("原始 {raw}"),
            })
        } else {
            spec_str
        };
        return (Cow::Borrowed(formatted), type_label, meta_hint);
    }
    match cell {
        Cell::Text(s) => (Cow::Borrowed(s), "文本", spec_str),
        Cell::Number(v) => match df.fmt.and_then(|f| f.format_number(*v).map(|s| (f, s))) {
            Some((f, formatted)) => (
                Cow::Owned(formatted),
                "数值",
                Some(format!("{} · 原始 {}", f.spec(), v)),
            ),
            None => (Cow::Owned(v.to_string()), "数值", spec_str),
        },
        Cell::Bytes(_) => (Cow::Owned(cell.display()), "原始字节", spec_str),
        Cell::Missing(_) => (Cow::Owned(cell.display()), "缺失值", spec_str),
    }
}

fn build_single_detail_side(
    cell: Option<&Cell>,
    df: DetailFormat<'_>,
    mark_all_changed: bool,
    hex_mode: bool,
) -> DetailSide {
    match cell {
        None => DetailSide {
            type_label: "不存在",
            meta_hint: None,
            segments: None,
        },
        Some(cell_ref @ Cell::Missing(tag))
            if effective_sas_formatted(cell_ref, df.sas_formatted).is_none() =>
        {
            let type_label = if tag.is_some() {
                "特殊缺失值"
            } else {
                "缺失值"
            };
            let label = match tag {
                Some(t) => format!(".{t}"),
                None => ".".into(),
            };
            let meta_hint = df
                .spec
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| df.fmt.map(SasFormat::spec));
            DetailSide {
                type_label,
                meta_hint,
                segments: Some(vec![DetailSegment::MissingTag {
                    label,
                    changed: mark_all_changed,
                }]),
            }
        }
        Some(other) => {
            let (raw, type_label, meta_hint) = detail_text(other, df);
            let chars: Vec<_> = raw.chars().map(|ch| (ch, mark_all_changed)).collect();
            let segments = if hex_mode {
                build_detail_hex_segments(&chars)
            } else {
                build_detail_segments(&chars)
            };
            DetailSide {
                type_label,
                meta_hint,
                segments: Some(segments),
            }
        }
    }
}

pub fn build_detail_sides(
    left: Option<&Cell>,
    right: Option<&Cell>,
    diff: CellDiff,
    left_fmt: DetailFormat<'_>,
    right_fmt: DetailFormat<'_>,
    hex_mode: bool,
) -> (DetailSide, DetailSide) {
    if diff == CellDiff::Changed
        && let (Some(l), Some(r)) = (left, right)
    {
        let left_missing_tag = matches!(l, Cell::Missing(_))
            && effective_sas_formatted(l, left_fmt.sas_formatted).is_none();
        let right_missing_tag = matches!(r, Cell::Missing(_))
            && effective_sas_formatted(r, right_fmt.sas_formatted).is_none();
        if left_missing_tag || right_missing_tag {
            return (
                build_single_detail_side(Some(l), left_fmt, true, hex_mode),
                build_single_detail_side(Some(r), right_fmt, true, hex_mode),
            );
        }
        let (mut left_raw, left_type, left_meta) = detail_text(l, left_fmt);
        let (mut right_raw, right_type, right_meta) = detail_text(r, right_fmt);
        if left_raw == right_raw {
            let l_raw = l.display();
            let r_raw = r.display();
            if l_raw != r_raw {
                left_raw = Cow::Owned(format!("{left_raw} ({l_raw})"));
                right_raw = Cow::Owned(format!("{right_raw} ({r_raw})"));
            }
        }
        let (left_chars, right_chars) = diff_chars(&left_raw, &right_raw);
        let left_segments = if hex_mode {
            build_detail_hex_segments(&left_chars)
        } else {
            build_detail_segments(&left_chars)
        };
        let right_segments = if hex_mode {
            build_detail_hex_segments(&right_chars)
        } else {
            build_detail_segments(&right_chars)
        };
        return (
            DetailSide {
                type_label: left_type,
                meta_hint: left_meta,
                segments: Some(left_segments),
            },
            DetailSide {
                type_label: right_type,
                meta_hint: right_meta,
                segments: Some(right_segments),
            },
        );
    }
    (
        build_single_detail_side(left, left_fmt, false, hex_mode),
        build_single_detail_side(right, right_fmt, false, hex_mode),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ds(
        name: &str,
        cols: Vec<(&str, bool, Vec<Cell>)>,
    ) -> Dataset {
        let rows = cols.first().map_or(0, |(_, _, v)| v.len());
        let variables: Vec<ColumnMeta> = cols
            .iter()
            .enumerate()
            .map(|(i, (n, is_num, _))| ColumnMeta {
                name: (*n).to_string(),
                is_numeric: *is_num,
                length: 8,
                label: String::new(),
                format: String::new(),
                varnum: i + 1,
            })
            .collect();
        let names = cols.iter().map(|(n, _, _)| (*n).to_string()).collect();
        let formats = vec![None; cols.len()];
        let formatted_columns = vec![None; cols.len()];
        let columns = cols.into_iter().map(|(_, _, v)| v).collect();
        Dataset {
            truncated: false,
            lib: "WORK".into(),
            name: name.into(),
            metadata: Some(DatasetMetadata {
                name: format!("WORK.{name}"),
                row_count: rows as u64,
                column_count: variables.len(),
                ..DatasetMetadata::default()
            }),
            variables,
            names,
            formats,
            formatted_columns,
            columns,
            rows,
        }
    }

    #[test]
    fn truncated_prefix_is_never_an_agreement() {
        let table = mk_ds("A", vec![("ID", true, vec![Cell::Number(1.0); 50_000])]);
        for (l, r) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut left = table.clone();
            let mut right = table.clone();
            left.truncated = l;
            right.truncated = r;
            let diff = DiffData::build(left, right);
            assert_eq!(diff.agreement_label().is_none(), l || r);
            assert_eq!(diff.partial_warning().is_some(), l || r);
        }
    }

    #[test]
    fn one_sided_column_is_navigable_until_hidden() {
        let ids = ("ID", true, vec![Cell::Number(1.), Cell::Number(2.)]);
        let a = mk_ds("A", vec![ids.clone(), ("X", true, vec![Cell::Number(3.), Cell::Number(4.)])]);
        let b = mk_ds("B", vec![ids]);
        for (l, r) in [(&a, &b), (&b, &a)] {
            for keys in [vec![], vec!["ID".into()]] {
                let mut d = DiffData::build_configured(l.clone(), r.clone(), 0., HashSet::new(), keys.clone());
                assert_eq!(d.visible_row_indices(true), vec![0, 1]);
                assert_eq!(d.diff_positions(&[0, 1], &d.visible_col_indices()), vec![(0, 1), (1, 1)]);
                d.configure(HashSet::from(["X".into()]), keys, 0.);
                assert!(d.visible_row_indices(true).is_empty());
                assert!(d.diff_positions(&[0, 1], &d.visible_col_indices()).is_empty());
            }
        }
    }

    #[test]
    fn search_can_cancel_and_handles_unicode_and_numeric_values() {
        let a = mk_ds("A", vec![("A", false, vec![Cell::Text("Été".into())]), ("B", true, vec![Cell::Number(-2.5)])]);
        let d = DiffData::build(a.clone(), a);
        assert_eq!(d.search_matches("ÉT", &[0], &[0, 1]), vec![(0, 0)]);
        assert_eq!(d.search_matches("-2.", &[0], &[0, 1]), vec![(0, 1)]);
        assert!(d.search_until("é", &[0], &[0, 1], || true).is_empty());
    }

    #[test]
    fn search_matches_displayed_negative_zero_on_either_side() {
        let a = mk_ds("A", vec![("X", true, vec![Cell::Number(0.), Cell::Number(-0.)])]);
        let b = mk_ds("B", vec![("X", true, vec![Cell::Number(-0.), Cell::Number(0.)])]);
        let d = DiffData::build(a, b);
        assert_eq!(d.changed_cells, 0);
        assert_eq!(d.search_matches("-0", &[0, 1], &[0]), vec![(0, 0), (1, 0)]);
    }

    #[test]
    fn column_alignment_ignores_case_and_order() {
        let left = mk_ds(
            "A",
            vec![
                ("id", false, vec![Cell::Text("1".into())]),
                ("X", true, vec![Cell::Number(1.25)]),
            ],
        );
        let right = mk_ds(
            "B",
            vec![
                ("x", true, vec![Cell::Number(1.25)]),
                ("ID", false, vec![Cell::Text("1".into())]),
            ],
        );
        let diff = DiffData::build(left, right);
        assert_eq!(diff.changed_cells, 0);
        // 名称与变量名大小写不同，元数据报告会标记差异，因此提示“数据值一致”。
        assert_eq!(diff.agreement_label(), Some("数据值一致"));

        let same = mk_ds("SAME", vec![("ID", false, vec![Cell::Text("1".into())])]);
        let exact = DiffData::build(same.clone(), same);
        assert_eq!(exact.agreement_label(), Some("完全一致"));
    }

    #[test]
    fn patience_and_key_alignment_detect_insert_delete_and_duplicates() {
        let left = mk_ds(
            "L",
            vec![
                ("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("3".into())]),
                ("val", true, vec![Cell::Number(10.0), Cell::Number(20.0), Cell::Number(30.0)]),
            ],
        );
        let right = mk_ds(
            "R",
            vec![
                ("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("4".into())]),
                ("val", true, vec![Cell::Number(10.0), Cell::Number(25.0), Cell::Number(40.0)]),
            ],
        );
        // 无主键时 Patience+Myers 会将相邻的未匹配块按位置配对为修改行。
        let seq_diff = DiffData::build(left.clone(), right.clone());
        assert_eq!(seq_diff.changed_rows, 2);
        assert_eq!(seq_diff.left_only_rows, 0);
        assert_eq!(seq_diff.right_only_rows, 0);

        // 纯插入行应识别为右表独有。
        let base = mk_ds(
            "B",
            vec![("id", false, vec![Cell::Text("1".into()), Cell::Text("3".into())])],
        );
        let ins = mk_ds(
            "I",
            vec![("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("3".into())])],
        );
        let ins_diff = DiffData::build(base, ins);
        assert_eq!(ins_diff.changed_rows, 0);
        assert_eq!(ins_diff.left_only_rows, 0);
        assert_eq!(ins_diff.right_only_rows, 1);

        let key_diff = DiffData::build_configured(
            left,
            right,
            0.0,
            HashSet::new(),
            vec!["id".into()],
        );
        assert_eq!(key_diff.changed_rows, 1);
        assert_eq!(key_diff.left_only_rows, 1);
        assert_eq!(key_diff.right_only_rows, 1);
        assert!(key_diff.key_report.warning().is_none());
    }

    #[test]
    fn numeric_tolerance_and_char_diff_work() {
        let left = mk_ds("L", vec![("x", true, vec![Cell::Number(1.00001)])]);
        let right = mk_ds("R", vec![("x", true, vec![Cell::Number(1.00002)])]);
        let strict = DiffData::build(left.clone(), right.clone());
        assert_eq!(strict.changed_cells, 1);
        let tol = DiffData::build_configured(left, right, 1e-4, HashSet::new(), Vec::new());
        assert_eq!(tol.changed_cells, 0);
        assert_eq!(tol.agreement_label(), Some("数值容差内一致"));

        let (lc, rc) = diff_chars("Hello", "Hello!");
        assert_eq!(lc.iter().filter(|(_, c)| *c).count(), 0);
        assert_eq!(rc.iter().filter(|(_, c)| *c).count(), 1);
    }

    #[test]
    fn metadata_report_flags_attribute_differences() {
        let left = mk_ds("L", vec![("a", true, vec![Cell::Number(1.0)])]);
        let mut right = mk_ds("R", vec![("a", false, vec![Cell::Text("1".into())])]);
        right.variables[0].length = 16;
        let diff = DiffData::build(left, right);
        assert!(diff.properties.has_changes());
        assert_eq!(diff.properties.changed_variables, 1);
    }

    #[test]
    fn custom_sas_formats_display_search_detail_and_disambiguate() {
        let mut left = mk_ds(
            "L",
            vec![
                ("ID", false, vec![Cell::Text("01".into()), Cell::Text("02".into()), Cell::Text("03".into())]),
                ("FLAG", true, vec![Cell::Number(1.0), Cell::Number(1.0), Cell::Missing(None)]),
                ("ARM", false, vec![Cell::Text("A".into()), Cell::Text("A1".into()), Cell::Text("C".into())]),
            ],
        );
        let mut right = mk_ds(
            "R",
            vec![
                ("ID", false, vec![Cell::Text("01".into()), Cell::Text("02".into()), Cell::Text("03".into())]),
                ("FLAG", true, vec![Cell::Number(2.0), Cell::Number(3.0), Cell::Missing(None)]),
                ("ARM", false, vec![Cell::Text("B".into()), Cell::Text("A2".into()), Cell::Text("C".into())]),
            ],
        );
        left.variables[1].format = "STATUS.".into();
        right.variables[1].format = "STATUS.".into();
        left.variables[2].format = "$GROUP.".into();
        right.variables[2].format = "$GROUP.".into();

        left.formatted_columns = vec![
            None,
            Some(vec!["Yes".into(), "Low".into(), "Unknown".into()]),
            Some(vec!["甲组".into(), "Active".into(), "丙组".into()]),
        ];
        right.formatted_columns = vec![
            None,
            Some(vec!["No".into(), "Low".into(), "".into()]),
            Some(vec!["乙组".into(), "Active".into(), "丙组".into()]),
        ];

        let diff = DiffData::build_configured(left, right, 0.0, HashSet::new(), vec!["ID".into()]);
        assert_eq!(diff.changed_cells, 4);

        // Row 0: numeric custom format (1 -> Yes, 2 -> No) and char custom format (A -> 甲组, B -> 乙组)
        assert_eq!(
            diff.formatted_for(0, 1, CellDiff::Changed, Some(GridPane::Unified)),
            (Some("Yes".into()), Some("No".into()))
        );
        assert_eq!(
            diff.formatted_for(0, 2, CellDiff::Changed, Some(GridPane::SplitLeft)),
            (Some("甲组".into()), Some("乙组".into()))
        );
        assert_eq!(diff.formatted_side_value(0, 1, GridPane::SplitLeft).as_deref(), Some("Yes"));
        assert_eq!(diff.formatted_side_value(0, 1, GridPane::SplitRight).as_deref(), Some("No"));

        // Row 1: differing raw values mapping to identical custom label must disambiguate
        assert_eq!(
            diff.formatted_for(1, 1, CellDiff::Changed, Some(GridPane::Unified)),
            (Some("Low (1)".into()), Some("Low (3)".into()))
        );
        assert_eq!(
            diff.formatted_for(1, 2, CellDiff::Changed, Some(GridPane::SplitLeft)),
            (Some("Active (A1)".into()), Some("Active (A2)".into()))
        );
        assert_eq!(
            diff.formatted_for(1, 2, CellDiff::Changed, Some(GridPane::SplitRight)),
            (Some("Active (A1)".into()), Some("Active (A2)".into()))
        );

        // Row 2: left missing cell has custom label "Unknown"; right missing cell is blank -> falls back to "." / MissingTag
        assert_eq!(
            diff.formatted_for(2, 1, CellDiff::Same, Some(GridPane::Unified)),
            (Some("Unknown".into()), None)
        );
        assert_eq!(diff.formatted_side_value(2, 1, GridPane::SplitRight).as_deref(), Some("."));
        assert_eq!(
            diff.formatted_for(2, 2, CellDiff::Same, Some(GridPane::Unified)),
            (Some("丙组".into()), None)
        );

        // Search matches custom-formatted labels
        let vis_rows = vec![0, 1, 2];
        let vis_cols = vec![0, 1, 2];
        assert_eq!(diff.search_matches("甲组", &vis_rows, &vis_cols), vec![(0, 2)]);
        assert_eq!(diff.search_matches("Unknown", &vis_rows, &vis_cols), vec![(2, 1)]);

        // Detail panel shows custom formatted text + format spec & raw value hint
        let (lc, rc) = diff.cells(0, 1);
        let (lf, rf) = diff.column_formats(1);
        let (ls, rs) = diff.formatted_cells(0, 1);
        let (lsp, rsp) = diff.column_format_specs(1);
        let (lsd, rsd) = build_detail_sides(
            lc,
            rc,
            CellDiff::Changed,
            DetailFormat { fmt: lf, sas_formatted: ls, spec: lsp },
            DetailFormat { fmt: rf, sas_formatted: rs, spec: rsp },
            false,
        );
        assert_eq!(lsd.meta_hint.as_deref(), Some("STATUS. · 原始 1"));
        assert_eq!(rsd.meta_hint.as_deref(), Some("STATUS. · 原始 2"));
        assert!(matches!(
            lsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Yes"
        ));

        // Detail panel for custom-formatted missing vs unmapped blank missing
        let (mlc, mrc) = diff.cells(2, 1);
        let (mls, mrs) = diff.formatted_cells(2, 1);
        let (mlsd, mrsd) = build_detail_sides(
            mlc,
            mrc,
            CellDiff::Same,
            DetailFormat { fmt: lf, sas_formatted: mls, spec: lsp },
            DetailFormat { fmt: rf, sas_formatted: mrs, spec: rsp },
            false,
        );
        assert_eq!(mlsd.meta_hint.as_deref(), Some("STATUS. · 原始 ."));
        assert!(matches!(
            mlsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Unknown"
        ));
        assert!(matches!(
            mrsd.segments.as_deref(),
            Some([DetailSegment::MissingTag { label, .. }]) if label == "."
        ));

        // Detail panel disambiguates identical custom formatted labels when raw values differ
        let (dlc, drc) = diff.cells(1, 2);
        let (dlf, drf) = diff.column_formats(2);
        let (dls, drs) = diff.formatted_cells(1, 2);
        let (dlsp, drsp) = diff.column_format_specs(2);
        let (dlsd, drsd) = build_detail_sides(
            dlc,
            drc,
            CellDiff::Changed,
            DetailFormat { fmt: dlf, sas_formatted: dls, spec: dlsp },
            DetailFormat { fmt: drf, sas_formatted: drs, spec: drsp },
            false,
        );
        assert!(matches!(
            dlsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Active (A1)"
        ));
        assert!(matches!(
            drsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Active (A2)"
        ));
    }
}

#[cfg(test)]
mod full_compare_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn hidden_set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn collect_lines(report: &FullReport) -> Vec<String> {
        let mut lines = Vec::new();
        for index in 0..report.page_count() {
            lines.extend(report.page(index).unwrap());
        }
        lines
    }

    fn run(
        left_names: &[&str],
        right_names: &[&str],
        left_rows: Vec<Vec<Cell>>,
        right_rows: Vec<Vec<Cell>>,
        keys: &[&str],
        hidden: &[&str],
        tolerance: f64,
    ) -> Result<FullReport, String> {
        let left_name_vec = strings(left_names);
        let right_name_vec = strings(right_names);
        let key_vec = strings(keys);
        let hidden_vec = hidden_set(hidden);
        compare_full(
            &left_name_vec,
            &right_name_vec,
            left_rows.into_iter().map(Ok::<Vec<Cell>, String>),
            right_rows.into_iter().map(Ok::<Vec<Cell>, String>),
            &key_vec,
            &hidden_vec,
            tolerance,
            |_, _| true,
        )
    }

    #[test]
    fn full_compare_more_than_50000_rows_detects_last_row_difference() {
        let total = 50_005usize;
        let mut left_rows = Vec::with_capacity(total);
        let mut right_rows = Vec::with_capacity(total);
        for index in 0..total {
            left_rows.push(vec![Cell::Number(index as f64), Cell::Number(index as f64)]);
            let right_value = if index + 1 == total {
                index as f64 + 9.0
            } else {
                index as f64
            };
            right_rows.push(vec![Cell::Number(index as f64), Cell::Number(right_value)]);
        }
        let names = strings(&["ID", "VAL"]);
        let hidden = HashSet::new();
        let mut last_seen = (0usize, 0usize);
        let report = compare_full(
            &names,
            &names,
            left_rows.into_iter().map(Ok::<Vec<Cell>, String>),
            right_rows.into_iter().map(Ok::<Vec<Cell>, String>),
            &[],
            &hidden,
            0.0,
            |left_read, right_read| {
                last_seen = (left_read, right_read);
                true
            },
        )
        .unwrap();
        assert_eq!(last_seen, (total, total));
        assert_eq!(report.page_count(), 1);
        let lines = report.page(0).unwrap();
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert!(line.contains("左行 50005"), "{line}");
        assert!(line.contains("右行 50005"), "{line}");
        assert!(line.contains("列 VAL"), "{line}");
        assert!(line.contains("左值 50004"), "{line}");
        assert!(line.contains("右值 50013"), "{line}");
        let summary = report.summary();
        assert!(summary.contains("左表行数: 50005"), "{summary}");
        assert!(summary.contains("差异条目总数: 1"), "{summary}");
    }

    #[test]
    fn full_compare_streams_million_row_generator() {
        let total = 1_000_000usize;
        let names = strings(&["ID", "VAL"]);
        let make_left = || {
            (0..total).map(|index| -> Result<Vec<Cell>, String> {
                Ok(vec![
                    Cell::Number(index as f64),
                    Cell::Number((index % 11) as f64),
                ])
            })
        };
        let make_right = || {
            (0..total).map(|index| -> Result<Vec<Cell>, String> {
                Ok(vec![
                    Cell::Number(index as f64),
                    Cell::Number((index % 11) as f64),
                ])
            })
        };
        let hidden = HashSet::new();
        let mut last_seen = (0usize, 0usize);
        let report = compare_full(
            &names,
            &names,
            make_left(),
            make_right(),
            &[],
            &hidden,
            0.0,
            |left_read, right_read| {
                last_seen = (left_read, right_read);
                true
            },
        )
        .unwrap();
        assert_eq!(last_seen, (total, total));
        assert_eq!(report.page_count(), 0);
        assert!(report.page(0).is_err());
        let summary = report.summary();
        assert!(summary.contains("左表行数: 1000000"), "{summary}");
        assert!(summary.contains("差异条目总数: 0"), "{summary}");
    }

    #[test]
    fn full_compare_pairs_duplicate_keys_by_occurrence_order_and_warns() {
        let left_rows = vec![
            vec![Cell::Text("A".into()), Cell::Number(1.0)],
            vec![Cell::Text("A".into()), Cell::Number(2.0)],
            vec![Cell::Text("A".into()), Cell::Number(3.0)],
            vec![Cell::Text("B".into()), Cell::Number(4.0)],
        ];
        let right_rows = vec![
            vec![Cell::Text("A".into()), Cell::Number(10.0)],
            vec![Cell::Text("A".into()), Cell::Number(20.0)],
            vec![Cell::Text("B".into()), Cell::Number(40.0)],
        ];
        let report = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            left_rows,
            right_rows,
            &["ID"],
            &[],
            0.0,
        )
        .unwrap();
        let summary = report.summary();
        assert!(summary.contains("重复主键提示"), "{summary}");
        assert!(summary.contains("已按出现顺序配对"), "{summary}");
        let lines = collect_lines(&report);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert!(
            lines[0].contains("变更")
                && lines[0].contains("左行 1")
                && lines[0].contains("右行 1")
                && lines[0].contains("左值 1")
                && lines[0].contains("右值 10"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("左行 2")
                && lines[1].contains("右行 2")
                && lines[1].contains("左值 2")
                && lines[1].contains("右值 20"),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].contains("仅左表行")
                && lines[2].contains("左行 3")
                && lines[2].contains("列 ID"),
            "{}",
            lines[2]
        );
        assert!(
            lines[3].contains("仅左表行")
                && lines[3].contains("左行 3")
                && lines[3].contains("列 VAL")
                && lines[3].contains("左值 3"),
            "{}",
            lines[3]
        );
        assert!(
            lines[4].contains("左行 4")
                && lines[4].contains("右行 3")
                && lines[4].contains("左值 4")
                && lines[4].contains("右值 40"),
            "{}",
            lines[4]
        );
    }

    #[test]
    fn full_compare_key_errors_and_exact_key_compare() {
        let unsorted_error = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            vec![
                vec![Cell::Text("B".into()), Cell::Number(1.0)],
                vec![Cell::Text("A".into()), Cell::Number(2.0)],
            ],
            vec![
                vec![Cell::Text("A".into()), Cell::Number(1.0)],
                vec![Cell::Text("B".into()), Cell::Number(2.0)],
            ],
            &["ID"],
            &[],
            0.0,
        )
        .unwrap_err();
        assert!(unsorted_error.contains("升序"), "{unsorted_error}");
        let missing_column_error = run(
            &["ID"],
            &["OTHER"],
            vec![vec![Cell::Text("A".into())]],
            vec![vec![Cell::Text("A".into())]],
            &["ID"],
            &[],
            0.0,
        )
        .unwrap_err();
        assert!(missing_column_error.contains("主键列缺失"), "{missing_column_error}");
        let missing_value_error = run(
            &["ID"],
            &["ID"],
            vec![vec![Cell::Missing(None)]],
            vec![vec![Cell::Missing(None)]],
            &["ID"],
            &[],
            0.0,
        )
        .unwrap_err();
        assert!(missing_value_error.contains("主键缺失"), "{missing_value_error}");

        let exact_report = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            vec![vec![Cell::Number(1.0), Cell::Number(10.0)]],
            vec![vec![Cell::Number(1.000000001), Cell::Number(10.0)]],
            &["ID"],
            &[],
            0.001,
        )
        .unwrap();
        let summary = exact_report.summary();
        assert!(!summary.contains("未发现差异"), "{summary}");
        let lines = collect_lines(&exact_report);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines.iter().all(|line| !line.contains("变更")), "{lines:?}");
        assert!(
            lines.iter().any(|line| line.contains("仅左表行")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("仅右表行")),
            "{lines:?}"
        );
    }

    #[test]
    fn full_compare_tolerance_and_raw_values() {
        let left_rows = vec![vec![Cell::Text("A".into()), Cell::Number(1.00001)]];
        let right_rows = vec![vec![Cell::Text("A".into()), Cell::Number(1.00002)]];
        let loose = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            left_rows.clone(),
            right_rows.clone(),
            &["ID"],
            &[],
            0.0001,
        )
        .unwrap();
        assert_eq!(loose.page_count(), 0);
        let loose_summary = loose.summary();
        assert!(loose_summary.contains("未发现差异"), "{loose_summary}");
        assert!(loose_summary.contains("数值容差: 0.0001"), "{loose_summary}");

        let strict = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            left_rows,
            right_rows,
            &["ID"],
            &[],
            0.0,
        )
        .unwrap();
        assert_eq!(strict.page_count(), 1);
        let lines = strict.page(0).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("左值 1.00001"), "{}", lines[0]);
        assert!(lines[0].contains("右值 1.00002"), "{}", lines[0]);
    }

    #[test]
    fn full_compare_quotes_text_and_keeps_exported_records_on_one_line() {
        let names = ["A", "B", "C"];
        let report = run(
            &names, &names,
            vec![vec![Cell::Text("1".into()), Cell::Text(".".into()), Cell::Text("中文\r\n\"末行\" ".into())]],
            vec![vec![Cell::number(1.), Cell::Missing(None), Cell::Text("".into())]],
            &[], &[], 0.,
        ).unwrap();
        let lines = report.page(0).unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].ends_with("左值 \"1\" | 右值 1"));
        assert!(lines[1].ends_with("左值 \".\" | 右值 ."));
        assert!(lines[2].ends_with(r#"左值 "中文\r\n\"末行\" " | 右值 """#));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        report.export(&path).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let details = text.split_once("\n差异明细:\n").unwrap().1;
        assert_eq!(details.lines().count(), 3);
        assert!(details.ends_with(&format!("3. {}\n", lines[2])));
    }

    #[test]
    fn full_compare_hidden_columns_are_ignored() {
        let left_rows = vec![vec![
            Cell::Text("A".into()),
            Cell::Number(1.0),
            Cell::Number(10.0),
            Cell::Number(999.0),
        ]];
        let right_rows = vec![vec![
            Cell::Text("A".into()),
            Cell::Number(2.0),
            Cell::Number(10.0),
        ]];
        let report = run(
            &["ID", "HID", "VAL", "LONLY"],
            &["ID", "hid", "VAL"],
            left_rows,
            right_rows,
            &["ID"],
            &["hid", "lonly"],
            0.0,
        )
        .unwrap();
        assert_eq!(report.page_count(), 0);
        let summary = report.summary();
        assert!(summary.contains("未发现差异"), "{summary}");
        assert!(
            summary.contains("隐藏列（不参与比较）: HID, LONLY"),
            "{summary}"
        );
    }

    #[test]
    fn full_compare_single_sided_rows_and_columns() {
        let left_rows = vec![
            vec![Cell::Text("A".into()), Cell::Number(1.0)],
            vec![Cell::Text("B".into()), Cell::Number(2.0)],
        ];
        let right_rows = vec![vec![Cell::Text("A".into()), Cell::Number(10.0)]];
        let report = run(
            &["ID", "LV"],
            &["ID", "RV"],
            left_rows,
            right_rows,
            &[],
            &[],
            0.0,
        )
        .unwrap();
        let summary = report.summary();
        assert!(summary.contains("仅左表可见列: LV"), "{summary}");
        assert!(summary.contains("仅右表可见列: RV"), "{summary}");
        assert!(summary.contains("左表行数: 2"), "{summary}");
        assert!(summary.contains("右表行数: 1"), "{summary}");
        let lines = collect_lines(&report);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(
            lines.iter().any(|line| line.contains("仅左表列")
                && line.contains("左行 1")
                && line.contains("列 LV")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("仅右表列")
                && line.contains("右行 1")
                && line.contains("列 RV")
                && line.contains("右值 10")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("仅左表行")
                && line.contains("左行 2")
                && line.contains("列 ID")
                && line.contains("左值 \"B\"")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("仅左表行")
                && line.contains("左行 2")
                && line.contains("列 LV")
                && line.contains("左值 2")),
            "{lines:?}"
        );
    }

    #[test]
    fn full_compare_empty_tables_and_no_common_visible_columns() {
        let empty_report = run(
            &["ID", "X"],
            &["ID"],
            Vec::new(),
            Vec::new(),
            &[],
            &[],
            0.0,
        )
        .unwrap();
        let empty_summary = empty_report.summary();
        assert!(empty_summary.contains("左表行数: 0"), "{empty_summary}");
        assert!(empty_summary.contains("右表行数: 0"), "{empty_summary}");
        assert!(empty_summary.contains("仅左表可见列: X"), "{empty_summary}");
        let empty_lines = collect_lines(&empty_report);
        assert_eq!(empty_lines.len(), 1, "{empty_lines:?}");
        assert!(
            empty_lines[0].contains("仅左表列") && empty_lines[0].contains("列 X"),
            "{:?}",
            empty_lines
        );

        let one_sided_empty = run(
            &["ID"],
            &["ID"],
            vec![
                vec![Cell::Number(1.0)],
                vec![Cell::Number(2.0)],
            ],
            Vec::new(),
            &[],
            &[],
            0.0,
        )
        .unwrap();
        let one_sided_lines = collect_lines(&one_sided_empty);
        assert_eq!(one_sided_lines.len(), 2, "{one_sided_lines:?}");
        assert!(one_sided_lines.iter().all(|line| line.contains("仅左表行")), "{one_sided_lines:?}");

        let no_common = run(
            &["A"],
            &["B"],
            vec![vec![Cell::Number(1.0)]],
            vec![vec![Cell::Number(2.0)]],
            &[],
            &[],
            0.0,
        )
        .unwrap();
        let no_common_summary = no_common.summary();
        assert!(no_common_summary.contains("无公共可见列"), "{no_common_summary}");
        let no_common_lines = collect_lines(&no_common);
        assert_eq!(no_common_lines.len(), 2, "{no_common_lines:?}");
        assert!(
            no_common_lines.iter().any(|line| line.contains("仅左表列")
                && line.contains("列 A")
                && line.contains("左值 1")),
            "{no_common_lines:?}"
        );
        assert!(
            no_common_lines.iter().any(|line| line.contains("仅右表列")
                && line.contains("列 B")
                && line.contains("右值 2")),
            "{no_common_lines:?}"
        );

        let all_hidden = run(
            &["A"],
            &["A"],
            vec![vec![Cell::Number(1.0)]],
            vec![vec![Cell::Number(2.0)]],
            &[],
            &["a"],
            0.0,
        )
        .unwrap();
        assert_eq!(all_hidden.page_count(), 0);
        assert!(all_hidden.summary().contains("无公共可见列"));
        assert!(!all_hidden.summary().contains("未发现差异"));
        assert_eq!(&*all_hidden.columns, &[("A".to_string(), true)]);
        assert!(run(&["A", "a"], &["A"], vec![], vec![], &[], &[], 0.0).is_err());
        assert!(run(&["A"], &["A"], vec![vec![Cell::Text("  ".into())]], vec![], &["A"], &[], 0.0).is_err());
    }

    #[test]
    fn full_compare_without_keys_uses_physical_row_numbers() {
        let left_rows = vec![
            vec![Cell::Number(1.0)],
            vec![Cell::Number(2.0)],
            vec![Cell::Number(3.0)],
        ];
        let right_rows = vec![vec![Cell::Number(1.0)], vec![Cell::Number(3.0)]];
        let report = run(
            &["ID"],
            &["ID"],
            left_rows.clone(),
            right_rows.clone(),
            &[],
            &[],
            0.0,
        )
        .unwrap();
        let lines = collect_lines(&report);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("变更")
                && lines[0].contains("左行 2")
                && lines[0].contains("右行 2")
                && lines[0].contains("左值 2")
                && lines[0].contains("右值 3"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("仅左表行")
                && lines[1].contains("左行 3")
                && lines[1].contains("左值 3"),
            "{}",
            lines[1]
        );
        let keyed = run(
            &["ID"],
            &["ID"],
            left_rows,
            right_rows,
            &["ID"],
            &[],
            0.0,
        )
        .unwrap();
        let keyed_lines = collect_lines(&keyed);
        assert_eq!(keyed_lines.len(), 1, "{keyed_lines:?}");
        assert!(
            keyed_lines[0].contains("仅左表行")
                && keyed_lines[0].contains("左行 2")
                && keyed_lines[0].contains("左值 2"),
            "{}",
            keyed_lines[0]
        );
    }

    #[test]
    fn full_compare_cancel_and_read_errors_stop_immediately() {
        let names = strings(&["ID"]);
        let hidden = HashSet::new();
        let generated = Arc::new(AtomicUsize::new(0));
        let left_generated = Arc::clone(&generated);
        let right_generated = Arc::clone(&generated);
        let left = (0..1000usize).map(move |index| {
            left_generated.fetch_add(1, AtomicOrdering::SeqCst);
            Ok::<Vec<Cell>, String>(vec![Cell::Number(index as f64)])
        });
        let right = (0..1000usize).map(move |index| {
            right_generated.fetch_add(1, AtomicOrdering::SeqCst);
            Ok::<Vec<Cell>, String>(vec![Cell::Number(index as f64)])
        });
        let mut calls = 0usize;
        let error = compare_full(
            &names,
            &names,
            left,
            right,
            &[],
            &hidden,
            0.0,
            |left_read, _right_read| {
                calls += 1;
                left_read < 5
            },
        )
        .unwrap_err();
        assert!(error.contains("取消"), "{error}");
        assert!(calls <= 12, "calls={calls}");
        assert!(
            generated.load(AtomicOrdering::SeqCst) <= 10,
            "generated={}",
            generated.load(AtomicOrdering::SeqCst)
        );

        let names = strings(&["ID"]);
        let left_rows = vec![
            Ok::<Vec<Cell>, String>(vec![Cell::Number(1.0)]),
            Err("磁盘读取失败".to_string()),
        ];
        let right_rows = vec![
            Ok::<Vec<Cell>, String>(vec![Cell::Number(1.0)]),
            Ok::<Vec<Cell>, String>(vec![Cell::Number(2.0)]),
        ];
        let error = compare_full(
            &names,
            &names,
            left_rows.into_iter(),
            right_rows.into_iter(),
            &[],
            &hidden,
            0.0,
            |_, _| true,
        )
        .unwrap_err();
        assert!(error.contains("读取左表第 2 行失败"), "{error}");
        assert!(error.contains("磁盘读取失败"), "{error}");

        let left_rows = vec![Ok::<Vec<Cell>, String>(vec![Cell::Number(1.0)])];
        let right_rows = vec![Err::<Vec<Cell>, String>("右表错误".to_string())];
        let error = compare_full(
            &names,
            &names,
            left_rows.into_iter(),
            right_rows.into_iter(),
            &[],
            &hidden,
            0.0,
            |_, _| true,
        )
        .unwrap_err();
        assert!(error.contains("读取右表第 1 行失败"), "{error}");
        assert!(error.contains("右表错误"), "{error}");
    }

    #[test]
    fn full_compare_paging_and_export_do_not_overwrite() {
        let total = 25usize;
        let left_rows: Vec<Vec<Cell>> = (0..total)
            .map(|index| vec![Cell::Number(index as f64), Cell::Number(index as f64)])
            .collect();
        let right_rows: Vec<Vec<Cell>> = (0..total)
            .map(|index| {
                vec![
                    Cell::Number(index as f64),
                    Cell::Number((index + 100) as f64),
                ]
            })
            .collect();
        let report = run(
            &["ID", "VAL"],
            &["ID", "VAL"],
            left_rows,
            right_rows,
            &[],
            &[],
            0.0,
        )
        .unwrap();
        assert_eq!(report.page_count(), 3);
        assert_eq!(report.page(0).unwrap().len(), 10);
        assert_eq!(report.page(1).unwrap().len(), 10);
        assert_eq!(report.page(2).unwrap().len(), 5);
        assert!(report.page(3).is_err());
        let cloned = report.clone();
        assert_eq!(cloned.page(0).unwrap(), report.page(0).unwrap());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("完整差异.txt");
        report.export(&path).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        let summary = report.summary();
        assert!(content.contains(&summary), "导出应包含摘要");
        assert!(
            content.contains("应用列（共同可见）: ID, VAL"),
            "{content}"
        );
        assert!(content.contains("主键: （无）"), "{content}");
        assert!(content.contains("数值容差: 0"), "{content}");
        assert!(
            content.contains("1. 变更 | 左行 1 | 右行 1 | 列 VAL | 左值 0 | 右值 100"),
            "{content}"
        );
        assert!(
            content.contains("25. 变更 | 左行 25 | 右行 25 | 列 VAL | 左值 24 | 右值 124"),
            "{content}"
        );

        std::fs::write(&path, "sentinel").unwrap();
        let error = report.export(&path).unwrap_err();
        assert!(error.contains("已存在") || error.contains("不覆盖"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel");
    }

    #[test]
    fn full_report_is_send_sync_and_serializes_concurrent_page_and_export() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FullReport>();

        let left_rows: Vec<Vec<Cell>> = (0..30)
            .map(|index| vec![Cell::Number(index as f64)])
            .collect();
        let right_rows: Vec<Vec<Cell>> = (0..30)
            .map(|index| vec![Cell::Number((index + 1) as f64)])
            .collect();
        let report = run(&["V"], &["V"], left_rows, right_rows, &[], &[], 0.0).unwrap();
        assert_eq!(report.page_count(), 3);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("并发.txt");
        let mut handles = Vec::new();
        for _ in 0..4 {
            let cloned = report.clone();
            handles.push(std::thread::spawn(move || {
                for index in [0usize, 2usize] {
                    assert_eq!(cloned.page(index).unwrap().len(), 10);
                }
            }));
        }
        let exporter = report.clone();
        let export_path = path.clone();
        let export_handle = std::thread::spawn(move || exporter.export(&export_path));
        for handle in handles {
            handle.join().unwrap();
        }
        export_handle.join().unwrap().unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.contains("30. 变更 | 左行 30 | 右行 30 | 列 V | 左值 29 | 右值 30"),
            "{content}"
        );
    }
}
