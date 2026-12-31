//! SAS Enterprise Guide 风格的代码自动补全引擎。
//!
//! 覆盖：
//! - 注释载体注解（委托给 `crate::annotations::build_completion_items`）
//! - `PROC <name>` 过程步、过程头选项、过程体语句（含 `PROC SQL` 子句）
//! - 数据集与逻辑库（`set `、`merge `、`data=`、`out=`、`from `、`join `、`base=`、`compare=` 等）
//! - 数据集选项 `ds(...)` 与按需拉取的列/变量元数据（`sashelp.vcolumn`）
//! - `ODS` 语句与目标选项、`CALL` 例程、`DATA` 步与全局语句、SAS 函数
//! - 宏语句/函数 `%...` 与自动/文档宏变量 `&...`

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, RwLock};

use anyhow::Result;
use gpui_kit::base::input::{CompletionProvider, Rope, highlight_contains};
use gpui_kit::{App, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse,
    CompletionTextEdit, CompletionTriggerKind, Documentation, TextEdit,
};

use crate::annotations::{DatasetCatalog, byte_to_lsp_pos, extract_declared_datasets};
use crate::snippets::{CodeSnippet, expand_body_for_completion};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogFetch {
    Library(String),
    Columns(String, String),
}

pub type CatalogFetcher = Arc<dyn Fn(CatalogFetch) + Send + Sync>;

struct Entry {
    name: &'static str,
    detail: &'static str,
    doc: &'static str,
}

const fn e(name: &'static str, detail: &'static str, doc: &'static str) -> Entry {
    Entry { name, detail, doc }
}

/// 高频核心过程步（补全排序优先）。
const CORE_PROCEDURES: &[Entry] = &[
    e("compare", "数据集比较过程", "比较两个数据集的结构与观测差异。\nproc compare base=ds1 compare=ds2; id key; run;"),
    e("contents", "数据集属性查看", "输出数据集变量、类型、长度、标签与格式信息。\nproc contents data=ds; run;"),
    e("copy", "逻辑库复制", "在逻辑库之间复制数据集或目录成员。\nproc copy in=lib1 out=lib2; select ds; run;"),
    e("corr", "相关性分析", "计算 Pearson/Spearman 相关系数及描述统计。\nproc corr data=ds; var x y; run;"),
    e("datasets", "逻辑库与数据集管理", "重命名、删除、修改变量属性与标签。\nproc datasets lib=work nolist; modify ds; quit;"),
    e("export", "导出外部文件", "将 SAS 数据集导出为 XLSX/CSV/TXT 等文件。\nproc export data=ds outfile='path' dbms=xlsx replace; run;"),
    e("format", "自定义格式", "创建数值/字符显示格式或输入格式。\nproc format; value sexf 1='男' 2='女'; run;"),
    e("freq", "频数与列联表", "计算频数、百分比及卡方/Fisher 检验。\nproc freq data=ds; tables var1*var2 / chisq; run;"),
    e("import", "导入外部文件", "将 XLSX/CSV/TXT 等文件导入为 SAS 数据集。\nproc import datafile='path' out=ds dbms=xlsx replace; run;"),
    e("lifetest", "生存分析 (KM)", "Kaplan-Meier 生存曲线与 Log-Rank 检验。\nproc lifetest data=ds; time aval*(cnsr(1)); strata trtp; run;"),
    e("logistic", "Logistic 回归", "二分类、有序或多分类 Logistic 回归建模。\nproc logistic data=ds; class trt; model y(event='1')=trt; run;"),
    e("means", "描述性统计", "计算 N/Mean/SD/Median/Min/Max 等统计量。\nproc means data=ds n mean std median min max; var x; run;"),
    e("mixed", "线性混合效应模型", "拟合混合效应模型与重复测量分析 (MMRM)。\nproc mixed data=ds; class trt visit; model chg=trt visit; run;"),
    e("npar1way", "非参数检验", "Wilcoxon、Kruskal-Wallis 等非参数检验。\nproc npar1way data=ds wilcoxon; class trt; var aval; run;"),
    e("phreg", "Cox 比例风险模型", "拟合 Cox 回归并估计风险比 (HR)。\nproc phreg data=ds; class trt; model aval*cnsr(1)=trt / rl; run;"),
    e("print", "打印数据集", "将数据集观测输出到结果窗口。\nproc print data=ds(obs=20) noobs label; run;"),
    e("printto", "重定向日志/输出", "将 SAS Log 或 Listing 重定向至文件或恢复标准输出。\nproc printto log='file.log' new; run;"),
    e("reg", "线性回归", "最小二乘线性回归建模与诊断。\nproc reg data=ds; model y=x1 x2; run;"),
    e("report", "临床/业务报表", "生成高度定制化的分组汇总与列表报表。\nproc report data=ds nowd split='|'; column a b; run;"),
    e("sgplot", "统计绘图", "绘制散点图、柱状图、折线图、箱线图、生存曲线等。\nproc sgplot data=ds; vbar x / response=y; run;"),
    e("sort", "排序与去重", "按 BY 变量排序并支持 nodupkey/noduprecs 去重。\nproc sort data=ds out=out nodupkey; by usubjid; run;"),
    e("sql", "SQL 查询引擎", "执行 ANSI SQL 查询、连接、分组汇总与宏变量赋值。\nproc sql; create table out as select * from ds; quit;"),
    e("summary", "汇总统计", "默认不打印输出，用于高速生成汇总数据集。\nproc summary data=ds nway; class grp; var x; output out=s mean=; run;"),
    e("tabulate", "交叉制表", "生成多维交叉汇总表格。\nproc tabulate data=ds; class grp; var x; table grp, x*(n mean); run;"),
    e("transpose", "数据转置", "长表与宽表互转。\nproc transpose data=ds out=wide; by id; id visit; var val; run;"),
    e("ttest", "t 检验", "单样本、两独立样本及配对 t 检验。\nproc ttest data=ds; class trt; var chg; run;"),
    e("univariate", "单变量分布分析", "分位数、正态性检验、极端值与直方图分析。\nproc univariate data=ds; var x; output out=q pctlpts=25 50 75; run;"),
    e("append", "追加观测", "将 data 数据集高效追加至 base 数据集末尾。\nproc append base=all data=part force; run;"),
];

/// 其他常用 Base / STAT / Graph / ETS / IML 过程步。
const EXTRA_PROCEDURES: &[Entry] = &[
    e("anova", "方差分析", "平衡设计方差分析。\nproc anova data=ds; class grp; model y=grp; run;"),
    e("arima", "ARIMA 时间序列", "自回归移动平均时间序列建模。"),
    e("autoreg", "自回归回归模型", "处理序列自相关的回归分析。"),
    e("boxplot", "箱线图", "绘制分组箱线图。"),
    e("calis", "结构方程模型", "协方差结构与路径分析。"),
    e("catalog", "目录管理", "管理 SAS 目录中的条目（宏、格式、模板等）。"),
    e("catmod", "分类数据分析", "加权最小二乘与对数线性模型。"),
    e("cimport", "导入传输文件", "读取由 PROC CPORT 生成的传输文件。"),
    e("cluster", "层次聚类分析", "执行层次聚类。"),
    e("corresp", "对应分析", "多维列联表对应分析。"),
    e("cport", "导出传输文件", "将数据集或目录打包为传输文件。"),
    e("delete", "删除数据集", "快速删除指定 SAS 数据集。"),
    e("discrim", "判别分析", "线性与非参数判别分析。"),
    e("document", "ODS 文档管理", "重放和重新组织 ODS 输出对象。"),
    e("download", "远程下载", "SAS/CONNECT 环境下从服务器下载数据。"),
    e("expand", "频率转换与插值", "时间序列频率变换与插值。"),
    e("factor", "因子分析", "探索性因子分析。"),
    e("fastclus", "K-Means 聚类", "大规模数据集快速聚类。"),
    e("fcmp", "自定义函数", "创建可供 DATA 步和 SQL 调用的 SAS 函数。"),
    e("fmm", "有限混合模型", "拟合有限混合分布模型。"),
    e("gam", "广义相加模型", "非参数平滑样条回归。"),
    e("gchart", "传统统计图", "SAS/GRAPH 条形图与饼图。"),
    e("genmod", "广义线性模型", "GLM / GEE / Poisson / 负二项回归。"),
    e("glimmix", "广义线性混合模型", "拟合 GLMM 模型。"),
    e("glm", "一般线性模型", "ANCOVA / 方差分析与 LSMeans 估计。"),
    e("glmselect", "变量选择", "逐步回归 / LASSO / 弹性网特征选择。"),
    e("gplot", "传统二维绘图", "SAS/GRAPH 折线图与散点图。"),
    e("groovy", "Groovy 脚本", "在 SAS 会话中执行 Groovy 代码。"),
    e("gslide", "标题/空白图页", "SAS/GRAPH 创建纯文字或空白图页。"),
    e("hpgenselect", "高性能 GLM 选择", "高性能广义线性模型变量选择。"),
    e("hplogistic", "高性能 Logistic", "高性能 Logistic 回归。"),
    e("hpmixed", "高性能混合模型", "高性能线性混合效应模型。"),
    e("hpreg", "高性能线性回归", "高性能线性回归。"),
    e("http", "HTTP 请求", "调用 REST API 或下载网络资源。\nproc http url='...' method='GET' out=resp; run;"),
    e("iclifetest", "区间删失生存分析", "区间删失数据非参数生存估计。"),
    e("icphreg", "区间删失 Cox 模型", "区间删失数据的比例风险模型。"),
    e("iml", "矩阵语言", "交互式矩阵运算与统计编程。"),
    e("json", "JSON 导出", "将 SAS 数据集导出为 JSON 格式。"),
    e("lifereg", "参数加速失效模型", "AFT 参数生存回归。"),
    e("loess", "局部加权回归", "LOESS 非参数平滑。"),
    e("lua", "Lua 脚本", "在 SAS 会话中执行 Lua 代码。"),
    e("mcmc", "贝叶斯 MCMC", "通用马尔可夫链蒙特卡洛抽样。"),
    e("mi", "多重插补", "为缺失数据生成多重插补数据集。"),
    e("mianalyze", "多重插补合并", "按 Rubin 规则合并多重插补结果。"),
    e("migrate", "逻辑库迁移", "迁移不同版本/编码的 SAS 数据集。"),
    e("model", "非线性联立模型", "拟合非线性方程组模型。"),
    e("nlmeans", "非线性均值对比", "非线性模型均值差估计。"),
    e("nlmixed", "非线性混合模型", "拟合 NLME 非线性混合效应模型。"),
    e("odstable", "ODS 表模板", "定义或修改 ODS 表布局。"),
    e("options", "系统选项列表", "列出当前 SAS 系统选项值。"),
    e("orthoreg", "正交最小二乘", "病态矩阵高精度线性回归。"),
    e("panel", "面板数据模型", "固定效应/随机效应面板回归。"),
    e("plan", "试验设计随机化", "生成随机化分组表。"),
    e("pls", "偏最小二乘", "PLS 回归与主成分回归。"),
    e("power", "样本量与把握度", "计算统计检验效能与所需样本量。"),
    e("princomp", "主成分分析", "PCA 降维分析。"),
    e("probit", "Probit 回归", "Probit 响应模型。"),
    e("pwencode", "密码编码", "对连接密码进行 SAS 加密编码。"),
    e("quantreg", "分位数回归", "拟合条件分位数回归模型。"),
    e("rank", "秩次计算", "计算变量秩次或分组分位等级。"),
    e("registry", "注册表管理", "查看或修改 SAS 注册表。"),
    e("robustreg", "稳健回归", "对异常值稳健的回归估计。"),
    e("rsreg", "响应面回归", "二次响应面分析。"),
    e("score", "线性评分", "使用系数矩阵计算线性得分。"),
    e("seqdesign", "成组序贯设计", "临床试验中期分析设计。"),
    e("seqtest", "成组序贯检验", "临床试验中期分析统计检验。"),
    e("sgdesign", "SG 图形设计器", "渲染 SGD 图形定义。"),
    e("sgpanel", "分面统计图", "按分类变量分面绘制多图面板。"),
    e("sgpie", "饼图/环图", "现代 ODS 饼图与环图。"),
    e("sgrender", "渲染 GTL 模板", "使用 GTL 模板渲染自定义图形。"),
    e("sgscatter", "散点图矩阵", "绘制多变量散点图矩阵。"),
    e("sgtree", "树形图", "现代层次树状图。"),
    e("standard", "变量标准化", "将数值变量标准化至指定均值与标准差。"),
    e("stdize", "稳健标准化", "支持多种位置与尺度估计的标准化。"),
    e("surveyfreq", "复杂抽样频数", "复杂抽样设计下的频数分析。"),
    e("surveylogistic", "复杂抽样 Logistic", "复杂抽样设计下的 Logistic 回归。"),
    e("surveymeans", "复杂抽样均值", "复杂抽样设计下的均值估计。"),
    e("surveyphreg", "复杂抽样 Cox", "复杂抽样设计下的比例风险模型。"),
    e("surveyreg", "复杂抽样回归", "复杂抽样设计下的线性回归。"),
    e("surveyselect", "随机抽样", "简单随机/分层/系统抽样。"),
    e("template", "ODS/GTL 模板", "定义样式、表格和图形模板。"),
    e("timeseries", "时间序列汇总", "时序聚合与季节分解。"),
    e("upload", "远程上传", "SAS/CONNECT 环境下上传数据至服务器。"),
    e("varclus", "变量聚类", "对变量进行聚类降维。"),
    e("varcomp", "方差分量估计", "估计随机效应方差分量。"),
    e("x12", "X-12 季节调整", "经济时间序列季节性调整。"),
];

const SET_OPTIONS: &[Entry] = &[
    e("end=", "末条观测标志", "最后一条观测时指定的临时变量为 1。"),
    e("nobs=", "观测数", "将输入数据集的观测总数保存到临时变量。"),
    e("indsname=", "来源表名", "保存当前观测的来源数据集名。"),
    e("point=", "直接访问", "指定保存观测序号的变量。"),
    e("key=", "索引访问", "按指定索引读取观测。"),
];

const DATASET_OPTIONS: &[Entry] = &[
    e("keep=", "保留变量", "仅保留指定变量：(keep=usubjid visitnum)。"),
    e("drop=", "丢弃变量", "排除指定变量：(drop=tmp_:)。"),
    e("rename=", "重命名变量", "重命名变量：(rename=(old=new))。"),
    e("where=", "筛选条件", "读取/输出前过滤观测：(where=(age>=18))。"),
    e("in=", "来源标志", "MERGE/SET 时创建临时布尔标志变量：(in=a)。"),
    e("obs=", "最大观测数", "限制读取的结束观测号：(obs=100)。"),
    e("firstobs=", "起始观测数", "指定开始读取的观测号：(firstobs=2)。"),
    e("label=", "数据集标签", "为输出数据集设置描述标签：(label='受试者数据')。"),
    e("compress=", "压缩存储", "设置数据集压缩方式：yes / char / binary / no。"),
    e("sortedby=", "排序标记", "声明数据集排序键元数据。"),
    e("index=", "创建索引", "在输出数据集上创建索引。"),
    e("encoding=", "字符编码", "指定数据集字符集编码。"),
    e("bufsize=", "页缓冲大小", "设置数据页字节大小。"),
];

const SQL_CLAUSES: &[Entry] = &[
    e("select", "SQL 子句", "选择输出列或表达式。"),
    e("distinct", "SQL 关键字", "去除重复结果行。"),
    e("from", "SQL 子句", "指定查询来源表。"),
    e("where", "SQL 子句", "按行过滤查询结果。"),
    e("left join", "SQL 连接", "左外连接。"),
    e("inner join", "SQL 连接", "内连接。"),
    e("right join", "SQL 连接", "右外连接。"),
    e("full join", "SQL 连接", "全外连接。"),
    e("cross join", "SQL 连接", "笛卡尔积连接。"),
    e("on", "SQL 子句", "指定连接条件。"),
    e("group by", "SQL 子句", "按列分组汇总。"),
    e("having", "SQL 子句", "过滤分组汇总结果。"),
    e("order by", "SQL 子句", "对输出行排序。"),
    e("case when", "SQL 表达式", "条件分支表达式 case when ... then ... else ... end。"),
    e("then", "SQL 关键字", "CASE 分支结果。"),
    e("else", "SQL 关键字", "CASE 默认结果。"),
    e("end", "SQL 关键字", "结束 CASE 表达式。"),
    e("as", "SQL 关键字", "为列或表指定别名。"),
    e("into :", "SQL 宏赋值", "将查询结果写入宏变量：into :cnt trimmed。"),
    e("trimmed", "SQL 宏选项", "去除宏变量前后空格。"),
    e("separated by", "SQL 宏选项", "将多行值拼接为单个宏变量。"),
    e("union", "集合运算", "合并两个查询并去重。"),
    e("union all", "集合运算", "合并两个查询并保留重复行。"),
    e("except", "集合运算", "返回前者有而后者无的行。"),
    e("intersect", "集合运算", "返回两个查询的交集。"),
    e("calculated", "SQL 关键字", "引用同一 SELECT 中已定义的计算列。"),
    e("between", "SQL 运算符", "闭区间判断 between a and b。"),
    e("like", "SQL 运算符", "模糊匹配（% 任意串，_ 单字符）。"),
    e("in", "SQL 运算符", "成员判断 in ('A', 'B')。"),
    e("is null", "SQL 条件", "判断是否为空/缺失。"),
    e("is missing", "SQL 条件", "判断是否为缺失值（SAS 扩展）。"),
    e("not", "SQL 逻辑", "逻辑非。"),
    e("and", "SQL 逻辑", "逻辑与。"),
    e("or", "SQL 逻辑", "逻辑或。"),
    e("desc", "排序方向", "降序排列。"),
    e("asc", "排序方向", "升序排列。"),
    e("count(*)", "聚合函数", "统计行数。"),
    e("coalesce", "SQL 函数", "返回首个非缺失数值。"),
    e("coalescec", "SQL 函数", "返回首个非空字符串。"),
    e("sum", "聚合函数", "求和。"),
    e("avg", "聚合函数", "均值。"),
    e("min", "聚合函数", "最小值。"),
    e("max", "聚合函数", "最大值。"),
];

const ODS_STATEMENTS: &[Entry] = &[
    e("rtf", "ODS RTF 目标", "输出 RTF 文档：ods rtf file='...' style=...;"),
    e("pdf", "ODS PDF 目标", "输出 PDF 文档：ods pdf file='...';"),
    e("excel", "ODS Excel 目标", "输出 XLSX 工作簿：ods excel file='...';"),
    e("html", "ODS HTML 目标", "输出 HTML 页面。"),
    e("html5", "ODS HTML5 目标", "输出 HTML5 页面。"),
    e("listing", "ODS Listing 目标", "控制传统纯文本 Listing 输出。"),
    e("output", "ODS 输出数据集", "将过程步输出对象保存为 SAS 数据集。"),
    e("select", "ODS 选择对象", "仅保留指定输出对象。"),
    e("exclude", "ODS 排除对象", "屏蔽指定输出对象。"),
    e("trace", "ODS 跟踪对象", "在日志中打印 ODS 输出对象名称。"),
    e("graphics", "ODS 图形选项", "设置图形开关、尺寸与分辨率。"),
    e("escapechar", "ODS 转义字符", "设置行内格式转义字符（如 '^'）。"),
    e("results", "ODS 结果控制", "控制结果窗口是否显示：ods results off;"),
    e("noptitle", "ODS 标题选项", "隐藏过程步默认标题。"),
    e("proctitle", "ODS 标题选项", "显示过程步默认标题。"),
    e("all", "ODS 全目标", "常用于 ods _all_ close;"),
    e("_all_", "ODS 全目标", "关闭或操作全部打开的 ODS 目标。"),
];

const ODS_DEST_OPTIONS: &[Entry] = &[
    e("file=", "输出文件路径", "指定输出文件完整路径。"),
    e("close;", "关闭目标", "关闭当前 ODS 输出目标并写入文件。"),
    e("style=", "输出样式", "指定 ODS 样式模板名称。"),
    e("startpage=", "分页控制", "yes / no / now / never。"),
    e("bodytitle", "标题置入正文", "将 TITLE/FOOTNOTE 放入正文区域。"),
    e("nogtitle", "隐藏图内标题", "不将 TITLE 渲染进图形内部。"),
    e("nogfootnote", "隐藏图内脚注", "不将 FOOTNOTE 渲染进图形内部。"),
    e("options(", "目标选项", "如 options(sheet_name='Sheet1')。"),
    e("bookmark=", "PDF 书签", "控制是否生成书签。"),
    e("pdftoc=", "PDF 目录层级", "设置 PDF 书签展开层级。"),
    e("author=", "文档作者", "设置文档元数据作者。"),
    e("title=", "文档标题", "设置文档元数据标题。"),
    e("width=", "图形宽度", "设置图形输出宽度（如 8in）。"),
    e("height=", "图形高度", "设置图形输出高度（如 5in）。"),
    e("imagefmt=", "图片格式", "png / svg / emf / jpeg 等。"),
    e("dpi=", "分辨率", "设置图片 DPI（如 300）。"),
    e("on", "开启", "启用该 ODS 设置。"),
    e("off", "关闭", "关闭该 ODS 设置。"),
];

const MACRO_ITEMS: &[Entry] = &[
    e("%macro", "定义宏", "%macro name(param=default); ... %mend;"),
    e("%mend", "结束宏定义", "结束当前宏定义。"),
    e("%let", "宏变量赋值", "%let var = value;"),
    e("%put", "输出宏日志", "%put NOTE: &var.;"),
    e("%if", "宏条件判断", "%if &cond %then %do; ... %end;"),
    e("%then", "宏条件分支", "与 %if 配对使用。"),
    e("%else", "宏否则分支", "与 %if ... %then 配对使用。"),
    e("%do", "宏代码块/循环", "%do i = 1 %to &n; ... %end;"),
    e("%end", "结束宏块", "结束 %do 块。"),
    e("%while", "宏条件循环", "%do %while(&cond); ... %end;"),
    e("%until", "宏直到循环", "%do %until(&cond); ... %end;"),
    e("%to", "宏计数循环", "%do i = 1 %to 10 %by 1;"),
    e("%by", "宏循环步长", "设置 %do 循环步长。"),
    e("%global", "声明全局宏变量", "%global var1 var2;"),
    e("%local", "声明局部宏变量", "%local var1 var2;"),
    e("%include", "引入外部 SAS 文件", "%include 'path/file.sas';"),
    e("%inc", "引入外部文件简写", "%inc 'path/file.sas';"),
    e("%sysfunc", "调用 SAS 函数", "%sysfunc(func(args), fmt)"),
    e("%qsysfunc", "调用函数并引用结果", "与 %sysfunc 相同但返回宏引用结果。"),
    e("%eval", "整数表达式求值", "%eval(&i + 1)"),
    e("%sysevalf", "浮点/逻辑求值", "%sysevalf(&a / &b)"),
    e("%str", "编译期宏引用", "屏蔽分号、逗号、括号等特殊字符。"),
    e("%nrstr", "编译期宏引用(含%&)", "同时屏蔽 % 与 &。"),
    e("%bquote", "运行期宏引用", "屏蔽未解析或运行时特殊字符。"),
    e("%nrbquote", "运行期宏引用(含%&)", "运行时屏蔽特殊字符及 % &。"),
    e("%superq", "安全读取宏变量", "不触发二次宏解析：%superq(var)。"),
    e("%unquote", "解除宏引用", "还原宏引用标记。"),
    e("%scan", "拆分第 N 项", "%scan(&list, &i, %str( ))"),
    e("%qscan", "安全拆分第 N 项", "保留宏引用语义的 %scan。"),
    e("%substr", "截取子串", "%substr(&s, 1, 4)"),
    e("%qsubstr", "安全截取子串", "保留宏引用语义的 %substr。"),
    e("%upcase", "转大写", "%upcase(&s)"),
    e("%qupcase", "安全转大写", "保留宏引用语义的 %upcase。"),
    e("%lowcase", "转小写", "%lowcase(&s)"),
    e("%qlowcase", "安全转小写", "保留宏引用语义的 %lowcase。"),
    e("%length", "字符串长度", "%length(&s)"),
    e("%index", "子串位置", "%index(&s, sub)"),
    e("%find", "查找子串", "%find(&s, sub)"),
    e("%countw", "词数统计", "%countw(&list, %str( ))"),
    e("%cmpres", "压缩多余空格", "%cmpres(&s)"),
    e("%qcmpres", "安全压缩空格", "保留宏引用语义的 %cmpres。"),
    e("%trim", "去除尾部空格", "%sysfunc(trim(...))"),
    e("%left", "左对齐", "%left(&s)"),
    e("%strip", "去除首尾空格", "%sysfunc(strip(...))"),
    e("%symdel", "删除全局宏变量", "%symdel var1 var2 / nowarn;"),
    e("%symexist", "判断宏变量是否存在", "%if %symexist(var) %then ..."),
    e("%symglobl", "是否全局宏变量", "%symglobl(var)"),
    e("%symlocal", "是否局部宏变量", "%symlocal(var)"),
    e("%sysget", "读取环境变量", "%sysget(PATH)"),
    e("%syslibname", "逻辑库校验", "检查逻辑库是否已分配。"),
    e("%sysprod", "产品许可检查", "%sysprod(STAT)"),
    e("%abort", "中止执行", "%abort cancel;"),
    e("%return", "返回宏", "提前退出当前宏。"),
    e("%goto", "宏跳转", "%goto label;"),
    e("%label", "宏标签", "%label:"),
    e("%copy", "宏复制", "从宏目录复制源码。"),
];

const AUTO_MACRO_VARS: &[Entry] = &[
    e("&sysdate", "自动宏变量", "会话启动日期（DATE7. 格式）。"),
    e("&sysdate9", "自动宏变量", "会话启动日期（DATE9. 格式）。"),
    e("&systime", "自动宏变量", "会话启动时间（HH:MM）。"),
    e("&sysday", "自动宏变量", "会话启动星期几。"),
    e("&sysver", "自动宏变量", "SAS 主版本号（如 9.4）。"),
    e("&sysvlong", "自动宏变量", "SAS 完整版本及维护级别。"),
    e("&syscc", "自动宏变量", "会话当前最大条件返回码。"),
    e("&syserr", "自动宏变量", "上一步 DATA/PROC 返回码。"),
    e("&sysrc", "自动宏变量", "最近操作返回码。"),
    e("&syslast", "自动宏变量", "最近创建的数据集名。"),
    e("&sysnobs", "自动宏变量", "最近数据集观测数。"),
    e("&sqlobs", "自动宏变量", "最近 PROC SQL 影响的观测数。"),
    e("&sysuserid", "自动宏变量", "当前运行用户名。"),
    e("&syshostname", "自动宏变量", "当前主机名。"),
    e("&sysencoding", "自动宏变量", "当前会话字符编码。"),
    e("&sysmacroname", "自动宏变量", "当前正在执行的宏名称。"),
    e("&syspbuff", "自动宏变量", "宏调用传入的原始参数列表。"),
    e("&sysparm", "自动宏变量", "启动参数 -SYSPARM 值。"),
    e("&sysindex", "自动宏变量", "本次会话已启动的宏调用计数。"),
    e("&sysinfo", "自动宏变量", "最近 PROC COMPARE 结果位掩码。"),
    e("&sysscp", "自动宏变量", "操作系统简称（如 WIN）。"),
    e("&sysscpl", "自动宏变量", "操作系统详细名称。"),
];

const GLOBAL_KEYWORDS: &[Entry] = &[
    e("data", "DATA 步", "创建或加工数据集：data out; set in; run;"),
    e("proc", "PROC 过程步", "调用 SAS 统计/数据过程：proc sort ...; run;"),
    e("run;", "结束步骤", "提交执行当前 DATA 或 PROC 步。"),
    e("quit;", "退出过程步", "结束 SQL/DATASETS/IML 等交互式过程步。"),
    e("libname", "逻辑库分配", "将逻辑库名映射到物理目录：libname raw 'path';"),
    e("filename", "文件引用分配", "将文件引用映射到路径或设备。"),
    e("options", "系统选项", "设置 SAS 系统选项（如 notes/mprint/linesize）。"),
    e("ods", "输出交付系统", "管理 RTF/PDF/Excel/HTML/Listing 输出。"),
    e("title", "页面标题", "设置输出顶部标题：title1 '...';"),
    e("title1", "一级标题", "设置第 1 行标题。"),
    e("title2", "二级标题", "设置第 2 行标题。"),
    e("footnote", "页面脚注", "设置输出底部脚注：footnote1 '...';"),
    e("footnote1", "一级脚注", "设置第 1 行脚注。"),
    e("footnote2", "二级脚注", "设置第 2 行脚注。"),
    e("goptions", "图形选项", "设置 SAS/GRAPH 图形设备选项。"),
    e("x", "系统命令", "执行操作系统命令。"),
    e("dm", "窗口命令", "发送 SAS 显示管理器命令。"),
];

const DATA_STEP_STATEMENTS: &[Entry] = &[
    e("set", "读取数据集", "逐行读取一个或多个输入数据集。"),
    e("merge", "横向合并", "按 BY 变量合并多个已排序数据集。"),
    e("update", "按主表更新", "用事务表更新主表观测。"),
    e("modify", "原地修改", "不重建表的情况下原地更新/删除观测。"),
    e("by", "分组/排序键", "指定分组变量（配合 first./last. 使用）。"),
    e("where", "筛选条件", "在进入 PDV 前过滤输入观测。"),
    e("if", "条件分支", "if cond then ... else ...;"),
    e("then", "条件主体", "与 if 配对。"),
    e("else", "否则分支", "与 if ... then 配对。"),
    e("do", "代码块/循环", "do; ... end; 或 do i=1 to n;"),
    e("end", "结束代码块", "结束 do / select 块。"),
    e("select", "多分支选择", "select (var); when (...) ...; otherwise ...; end;"),
    e("when", "选择分支", "在 select 块中匹配值。"),
    e("otherwise", "默认分支", "在 select 块中兜底。"),
    e("output", "输出观测", "立即将当前 PDV 写入输出数据集。"),
    e("delete", "删除当前观测", "跳过当前观测不写入输出。"),
    e("keep", "保留变量", "仅保留指定输出变量。"),
    e("drop", "丢弃变量", "从输出中排除指定变量。"),
    e("retain", "保留跨行值", "在观测迭代间保持变量值或赋初值。"),
    e("length", "定义变量长度", "在 SET 前显式声明字符/数值变量长度。"),
    e("attrib", "批量设置属性", "一次定义 length/label/format/informat。"),
    e("label", "变量标签", "为变量设置描述标签：label var='标签';"),
    e("format", "显示格式", "为变量指定输出格式：format dt yymmdd10.;"),
    e("informat", "输入格式", "为变量指定读取格式。"),
    e("rename", "重命名变量", "rename old=new;"),
    e("array", "数组定义", "定义变量数组以便循环批量处理。"),
    e("call", "调用例程", "调用 SAS CALL 例程（如 call symputx）。"),
    e("put", "写出日志/文本", "将内容写入日志或 FILE 目标。"),
    e("putlog", "写出日志", "固定写入 SAS 日志而不影响当前 FILE。"),
    e("input", "读取字段", "从 INFILE 或 DATALINES 读取数据。"),
    e("infile", "外部输入文件", "指定要读取的外部文本文件。"),
    e("file", "外部输出文件", "指定 PUT 语句输出目标。"),
    e("datalines", "内联数据", "在代码内嵌入数据行。"),
    e("cards", "内联数据别名", "同 datalines。"),
    e("stop", "停止 DATA 步", "立即停止当前 DATA 步执行。"),
    e("return", "返回顶部", "立即结束本次迭代并返回 DATA 步顶部。"),
    e("leave", "跳出循环", "立即跳出当前 do 循环。"),
    e("continue", "继续下次循环", "跳过本轮循环剩余语句。"),
    e("goto", "跳转标签", "跳转到指定标签位置。"),
    e("link", "子例程跳转", "跳转至标签并在 return 时返回。"),
    e("declare", "声明哈希对象", "declare hash h(dataset:'...');"),
    e("run;", "结束 DATA 步", "提交执行当前 DATA 步。"),
];

const CALL_ROUTINES: &[Entry] = &[
    e("symputx", "CALL 例程", "call symputx('mvar', value, 'L'/'G'); 安全去空格赋值宏变量。"),
    e("symput", "CALL 例程", "call symput('mvar', value); 将变量值写入宏变量。"),
    e("missing", "CALL 例程", "call missing(of _all_); 将变量批量置为缺失。"),
    e("execute", "CALL 例程", "call execute('SAS code'); 动态提交 SAS 代码。"),
    e("prxchange", "CALL 例程", "call prxchange(rx, times, src, dest); 正则替换。"),
    e("prxsubstr", "CALL 例程", "call prxsubstr(rx, src, pos, len); 获取正则匹配位置。"),
    e("prxposn", "CALL 例程", "call prxposn(rx, cap, pos, len); 获取捕获组位置。"),
    e("prxnext", "CALL 例程", "call prxnext(rx, start, stop, src, pos, len); 循环匹配。"),
    e("prxfree", "CALL 例程", "call prxfree(rx); 释放已编译正则。"),
    e("scan", "CALL 例程", "call scan(str, n, pos, len, delim); 定位第 N 个词。"),
    e("sortn", "CALL 例程", "call sortn(of x1-x5); 数值变量原地排序。"),
    e("sortc", "CALL 例程", "call sortc(of c1-c5); 字符变量原地排序。"),
    e("streaminit", "CALL 例程", "call streaminit(seed); 初始化 RAND 随机数种子。"),
    e("label", "CALL 例程", "call label(var, lbl); 读取变量标签。"),
    e("vname", "CALL 例程", "call vname(var, name); 读取变量名称。"),
    e("cats", "CALL 例程", "call cats(dest, a, b); 就地拼接并去空格。"),
    e("catx", "CALL 例程", "call catx(sep, dest, a, b); 就地按分隔符拼接。"),
    e("sleep", "CALL 例程", "call sleep(seconds, 1); 暂停执行指定秒数。"),
];

const SAS_FUNCTIONS: &[Entry] = &[
    // 缺失与逻辑
    e("missing(", "函数", "missing(x)：判断数值或字符变量是否缺失。"),
    e("cmiss(", "函数", "cmiss(of x1-x5)：统计字符/数值列表中缺失项个数。"),
    e("nmiss(", "函数", "nmiss(of x1-x5)：统计数值缺失个数。"),
    e("coalesce(", "函数", "coalesce(a, b, ...)：返回首个非缺失数值。"),
    e("coalescec(", "函数", "coalescec(a, b, ...)：返回首个非空字符串。"),
    e("ifc(", "函数", "ifc(cond, 'true', 'false', 'miss')：返回字符结果。"),
    e("ifn(", "函数", "ifn(cond, true_n, false_n, miss_n)：返回数值结果。"),
    e("whichc(", "函数", "whichc(target, a, b, ...)：字符值匹配位置。"),
    e("whichn(", "函数", "whichn(target, a, b, ...)：数值匹配位置。"),
    // 字符串
    e("strip(", "函数", "strip(s)：去除首尾空白。"),
    e("trim(", "函数", "trim(s)：去除尾部空白（空串返回单空格）。"),
    e("trimn(", "函数", "trimn(s)：去除尾部空白（空串返回空串）。"),
    e("left(", "函数", "left(s)：将字符左对齐。"),
    e("right(", "函数", "right(s)：将字符右对齐。"),
    e("compress(", "函数", "compress(s, chars, mod)：移除或保留指定字符。"),
    e("compbl(", "函数", "compbl(s)：将连续空白折叠为单个空格。"),
    e("cat(", "函数", "cat(a, b, ...)：原样拼接字符串。"),
    e("cats(", "函数", "cats(a, b, ...)：去首尾空格后拼接。"),
    e("catt(", "函数", "catt(a, b, ...)：去尾部空格后拼接。"),
    e("catx(", "函数", "catx(sep, a, b, ...)：去首尾空格并按分隔符拼接。"),
    e("scan(", "函数", "scan(s, n, delim)：提取第 n 个子串。"),
    e("countw(", "函数", "countw(s, delim)：统计词数。"),
    e("count(", "函数", "count(s, sub)：统计子串出现次数。"),
    e("substr(", "函数", "substr(s, pos, len)：截取子串。"),
    e("substrn(", "函数", "substrn(s, pos, len)：安全截取子串（可返回空串）。"),
    e("index(", "函数", "index(s, sub)：返回子串首次出现位置。"),
    e("indexw(", "函数", "indexw(s, word, delim)：按词查找位置。"),
    e("find(", "函数", "find(s, sub, mod, start)：灵活子串查找。"),
    e("findw(", "函数", "findw(s, word, delim, mod)：按词查找。"),
    e("tranwrd(", "函数", "tranwrd(s, target, repl)：替换所有子串。"),
    e("translate(", "函数", "translate(s, to, from)：逐字符映射替换。"),
    e("upcase(", "函数", "upcase(s)：转为大写。"),
    e("lowcase(", "函数", "lowcase(s)：转为小写。"),
    e("propcase(", "函数", "propcase(s)：每个单词首字母大写。"),
    e("length(", "函数", "length(s)：返回去尾空后字节长度（空串返回 1）。"),
    e("lengthn(", "函数", "lengthn(s)：返回去尾空后字节长度（空串返回 0）。"),
    e("lengthc(", "函数", "lengthc(s)：返回变量定义总长度。"),
    e("klength(", "函数", "klength(s)：返回 DBCS/UTF-8 字符数。"),
    e("ksubstr(", "函数", "ksubstr(s, pos, len)：按字符安全截取中文子串。"),
    e("repeat(", "函数", "repeat(s, n)：额外重复字符串 n 次。"),
    e("reverse(", "函数", "reverse(s)：反转字符串。"),
    e("verify(", "函数", "verify(s, ref)：返回首个不在 ref 中的字符位置。"),
    e("anydigit(", "函数", "anydigit(s)：查找首个数字位置。"),
    e("anyalpha(", "函数", "anyalpha(s)：查找首个字母位置。"),
    e("notdigit(", "函数", "notdigit(s)：查找首个非数字位置。"),
    e("prxparse(", "函数", "prxparse('/regex/')：编译 Perl 正则并返回 ID。"),
    e("prxmatch(", "函数", "prxmatch(rx, s)：执行正则匹配返回起始位置。"),
    e("prxchange(", "函数", "prxchange(rx, times, s)：执行正则替换。"),
    // 类型转换与格式
    e("input(", "函数", "input(s, informat)：将字符按输入格式转换为数值/字符。"),
    e("put(", "函数", "put(val, format)：将值按输出格式转换为字符。"),
    e("inputn(", "函数", "inputn(s, informat_var)：动态输入格式转换。"),
    e("putn(", "函数", "putn(val, format_var)：动态输出格式转换。"),
    e("vvalue(", "函数", "vvalue(var)：返回变量格式化后的显示字符串。"),
    e("vvaluex(", "函数", "vvaluex('var')：按变量名返回格式化字符串。"),
    // 日期时间
    e("today(", "函数", "today()：返回当前 SAS 日期。"),
    e("date(", "函数", "date()：同 today()。"),
    e("time(", "函数", "time()：返回当前 SAS 时间。"),
    e("datetime(", "函数", "datetime()：返回当前 SAS 日期时间。"),
    e("mdy(", "函数", "mdy(m, d, y)：构造 SAS 日期。"),
    e("dhms(", "函数", "dhms(date, h, m, s)：构造 SAS 日期时间。"),
    e("hms(", "函数", "hms(h, m, s)：构造 SAS 时间。"),
    e("datepart(", "函数", "datepart(dt)：从日期时间提取日期。"),
    e("timepart(", "函数", "timepart(dt)：从日期时间提取时间。"),
    e("year(", "函数", "year(date)：提取年份。"),
    e("month(", "函数", "month(date)：提取月份。"),
    e("day(", "函数", "day(date)：提取日。"),
    e("hour(", "函数", "hour(t)：提取小时。"),
    e("minute(", "函数", "minute(t)：提取分钟。"),
    e("second(", "函数", "second(t)：提取秒。"),
    e("qtr(", "函数", "qtr(date)：提取季度。"),
    e("weekday(", "函数", "weekday(date)：返回星期（1=周日..7=周六）。"),
    e("intck(", "函数", "intck('interval', from, to)：计算日期/时间间隔数。"),
    e("intnx(", "函数", "intnx('interval', start, inc, align)：推进日期/时间。"),
    e("yrdif(", "函数", "yrdif(start, end, 'AGE')：精确计算年差/年龄。"),
    // 数学与统计
    e("sum(", "函数", "sum(of x1-x5)：忽略缺失值求和。"),
    e("mean(", "函数", "mean(of x1-x5)：忽略缺失值求均值。"),
    e("std(", "函数", "std(of x1-x5)：样本标准差。"),
    e("median(", "函数", "median(of x1-x5)：中位数。"),
    e("min(", "函数", "min(of x1-x5)：最小值。"),
    e("max(", "函数", "max(of x1-x5)：最大值。"),
    e("n(", "函数", "n(of x1-x5)：非缺失数值个数。"),
    e("round(", "函数", "round(x, unit)：四舍五入。"),
    e("int(", "函数", "int(x)：向零截断取整。"),
    e("floor(", "函数", "floor(x)：向下取整。"),
    e("ceil(", "函数", "ceil(x)：向上取整。"),
    e("abs(", "函数", "abs(x)：绝对值。"),
    e("sqrt(", "函数", "sqrt(x)：平方根。"),
    e("log(", "函数", "log(x)：自然对数。"),
    e("log10(", "函数", "log10(x)：常用对数。"),
    e("exp(", "函数", "exp(x)：自然指数。"),
    e("mod(", "函数", "mod(a, b)：取模。"),
    e("rand(", "函数", "rand('Normal', mu, sd)：生成随机数。"),
    // 元数据与宏交互
    e("symget(", "函数", "symget('mvar')：在 DATA 步读取宏变量值。"),
    e("symgetn(", "函数", "symgetn('mvar')：读取宏变量并转为数值。"),
    e("open(", "函数", "open('ds', 'i')：打开数据集并返回 dsid。"),
    e("close(", "函数", "close(dsid)：关闭数据集句柄。"),
    e("attrn(", "函数", "attrn(dsid, 'nlobs')：获取数值型数据集属性。"),
    e("varnum(", "函数", "varnum(dsid, 'var')：获取变量序号。"),
    e("vartype(", "函数", "vartype(dsid, num)：获取变量类型 (C/N)。"),
    e("varlen(", "函数", "varlen(dsid, num)：获取变量字节长度。"),
    e("varname(", "函数", "varname(dsid, num)：获取变量名。"),
    e("exist(", "函数", "exist('lib.ds')：判断数据集是否存在。"),
    e("fileexist(", "函数", "fileexist('path')：判断文件是否存在。"),
    e("lag(", "函数", "lag(x)：获取上一条观测的值。"),
    e("dif(", "函数", "dif(x)：当前值减上一条观测值。"),
    e("monotonic(", "函数", "monotonic()：返回行号（非官方 SQL 辅助）。"),
    e("uuidgen(", "函数", "uuidgen()：生成 UUID 字符串。"),
];

macro_rules! static_entries { ($($item:expr),* $(,)?) => {{ const ITEMS: &[Entry] = &[$($item),*]; ITEMS }}; }

fn proc_header_options(proc_name: &str) -> &'static [Entry] {
    match proc_name {
        "sort" => static_entries![
            e("data=", "输入数据集", "指定待排序数据集。"),
            e("out=", "输出数据集", "指定排序后输出数据集（省略则原地排序）。"),
            e("nodupkey", "按主键去重", "删除 BY 变量相同的重复观测，保留首条。"),
            e("noduprecs", "整行去重", "删除完全相同的重复观测。"),
            e("nodup", "整行去重别名", "同 noduprecs。"),
            e("dupout=", "重复记录输出", "将被剔除的重复观测保存到指定数据集。"),
            e("dupsout=", "重复记录输出", "同 dupout=。"),
            e("uniqueout=", "唯一记录输出", "仅输出无重复的观测。"),
            e("nouniquekey", "仅保留重复键", "仅保留 BY 键出现次数 > 1 的记录。"),
            e("equals", "稳定排序", "保持相等键之间的原始相对顺序。"),
            e("noequals", "非稳定排序", "允许打乱相等键的原始顺序。"),
            e("force", "强制排序", "即使已有排序标记仍重新排序。"),
            e("sortseq=", "排序规则", "如 sortseq=linguistic(numeric_collation=on)。"),
            e("threads", "多线程排序", "启用并行排序。"),
            e("tagsort", "省内存排序", "仅对键与指针排序。"),
        ],
        "compare" => static_entries![
            e("base=", "基准数据集", "主参考数据集。"),
            e("compare=", "待比较数据集", "与基准比较的目标数据集。"),
            e("comp=", "待比较简写", "同 compare=。"),
            e("data=", "基准数据集别名", "同 base=。"),
            e("criterion=", "数值容差", "指定允许的浮点比较阈值（如 0.0001）。"),
            e("crit=", "数值容差简写", "同 criterion=。"),
            e("method=", "比较方法", "exact / absolute / relative / percent。"),
            e("listall", "列出所有差异", "详细输出所有不同观测、变量与属性。"),
            e("listvar", "列出差异变量", "输出仅存在于单侧的变量。"),
            e("listobs", "列出差异观测", "输出仅存在于单侧的观测。"),
            e("novalues", "忽略取值比较", "仅比较数据集结构元数据。"),
            e("noprint", "静默输出", "不打印报表（常与 out= 配合）。"),
            e("out=", "输出差异表", "将差异明细保存至数据集。"),
            e("outnoequal", "仅输出差异行", "out= 中仅包含不相等的行。"),
            e("outbase", "输出基准行", "out= 中包含基准表行。"),
            e("outcomp", "输出比较行", "out= 中包含比较表行。"),
            e("outdif", "输出差值行", "out= 中包含差值行。"),
            e("maxprint=", "最大打印差异数", "限制报告显示的差异条目数。"),
            e("transpose", "转置显示", "按观测纵向展示差异。"),
        ],
        "sql" => static_entries![
            e("noprint", "不打印查询结果", "常用于 select ... into :macro。"),
            e("outobs=", "限制输出行数", "限制 SELECT 输出前 N 行。"),
            e("inobs=", "限制读取行数", "限制源表读取前 N 行。"),
            e("nowarn", "隐藏警告", "屏蔽部分 SQL 警告。"),
            e("number", "显示行号", "在输出结果中加入行号列。"),
            e("feedback", "打印语句展开", "在日志打印展开后的 SQL 语句。"),
            e("stimer", "分步计时", "在日志打印每条 SQL 耗时。"),
            e("double", "双倍行距", "输出行间留空行。"),
            e("magic=", "优化策略", "如 magic=102（哈希连接提示）。"),
        ],
        "freq" => static_entries![
            e("data=", "输入数据集", "指定分析数据集。"),
            e("noprint", "不打印报表", "仅输出 out= 数据集。"),
            e("order=", "类别排序", "internal / formatted / freq / data。"),
            e("compress", "紧凑输出", "减少交叉表空白。"),
            e("page", "每表一页", "每个 tables 项单独分页。"),
        ],
        "means" | "summary" => static_entries![
            e("data=", "输入数据集", "指定分析数据集。"),
            e("nway", "仅输出最高阶交叉", "仅保留所有 class 变量的完整交叉组合。"),
            e("missing", "缺失作为独立组", "将 class 变量的缺失值当作有效类别。"),
            e("noprint", "不打印报表", "仅生成 output out= 数据集。"),
            e("completetypes", "补全空组合", "输出所有可能的类别组合。"),
            e("maxdec=", "小数位数", "设置打印统计量的小数位数。"),
            e("order=", "类别排序", "internal / formatted / freq / data。"),
            e("n", "非缺失数", "统计非缺失观测数。"),
            e("nmiss", "缺失数", "统计缺失观测数。"),
            e("mean", "均值", "计算算术平均值。"),
            e("std", "标准差", "计算样本标准差。"),
            e("median", "中位数", "计算中位数。"),
            e("min", "最小值", "计算最小值。"),
            e("max", "最大值", "计算最大值。"),
            e("q1", "第 25 百分位", "计算 Q1。"),
            e("q3", "第 75 百分位", "计算 Q3。"),
            e("qrange", "四分位距", "计算 IQR。"),
            e("sum", "合计", "计算总和。"),
            e("clm", "置信区间", "均值双侧置信区间。"),
        ],
        "transpose" => static_entries![
            e("data=", "输入数据集", "指定待转置数据集。"),
            e("out=", "输出数据集", "指定转置后的输出数据集。"),
            e("prefix=", "输出列前缀", "自动命名列的前缀（如 col）。"),
            e("name=", "源变量名列", "指定存放原变量名的列名。"),
            e("label=", "源标签列", "指定存放原变量标签的列名。"),
            e("let", "允许重复 ID", "当 ID 重复时取最后一条覆盖。"),
            e("delimiter=", "列名分隔符", "多 ID 变量拼接时的分隔符。"),
        ],
        "report" => static_entries![
            e("data=", "输入数据集", "指定报表数据源。"),
            e("nowd", "非窗口模式", "无交互窗口输出（必加常用选项）。"),
            e("split=", "换行符", "如 split='|' 指定列头换行符号。"),
            e("missing", "显示缺失组", "将分组变量的缺失值作为一组输出。"),
            e("headline", "标题下划线", "Listing 下在标题下方画线。"),
            e("headskip", "标题空行", "Listing 下标题后空一行。"),
            e("spanrows", "合并跨行单元格", "RTF/PDF 中合并相同组/序单元格。"),
            e("ps=", "每页行数", "Listing 每页行数。"),
            e("ls=", "每行宽度", "Listing 每行字符宽度。"),
            e("style(", "样式覆盖", "如 style(report)=[width=100%]。"),
        ],
        "print" => static_entries![
            e("data=", "输入数据集", "指定打印数据集。"),
            e("noobs", "隐藏观测号", "不显示 Obs 列。"),
            e("label", "显示变量标签", "使用标签代替变量名作为列头。"),
            e("split=", "换行符", "列头换行字符。"),
            e("round", "按格式舍入", "求和前按显示格式舍入。"),
            e("double", "双倍行距", "观测行间留空行。"),
            e("width=", "列宽策略", "full / min / uniform。"),
        ],
        "contents" => static_entries![
            e("data=", "输入数据集", "如 data=lib._all_ 或 data=work.dm。"),
            e("out=", "输出元数据表", "将变量元数据保存为 SAS 数据集。"),
            e("varnum", "按创建顺序", "按变量在表中的物理位置列出。"),
            e("short", "简略输出", "仅列出变量名。"),
            e("nods", "仅列出成员", "使用 _all_ 时不展开每个表详情。"),
            e("noprint", "不打印报表", "仅生成 out= 元数据表。"),
            e("order=", "变量排序", "varnum / collate / ignorecase。"),
        ],
        "univariate" => static_entries![
            e("data=", "输入数据集", "指定分析数据集。"),
            e("noprint", "不打印报表", "仅输出统计量数据集。"),
            e("normal", "正态性检验", "执行 Shapiro-Wilk / KS 等正态性检验。"),
            e("plot", "字符分布图", "在 Listing 输出茎叶图与箱线图。"),
            e("nextrobs=", "极端值个数", "显示最大/最小的 N 个观测。"),
        ],
        "datasets" => static_entries![
            e("library=", "目标逻辑库", "指定要管理的逻辑库（简写 lib=）。"),
            e("lib=", "目标逻辑库简写", "同 library=。"),
            e("nolist", "不列目录", "静默执行，减少日志输出。"),
            e("memtype=", "成员类型", "data / view / catalog / all。"),
            e("kill", "清空逻辑库", "删除目标逻辑库内所有成员（慎用！）。"),
            e("nowarn", "隐藏警告", "成员不存在时不报 WARNING。"),
            e("nodetails", "简略详情", "隐藏大小与修改日期列。"),
        ],
        "format" => static_entries![
            e("library=", "格式目录库", "将格式保存到指定逻辑库（如 library=work.formats）。"),
            e("lib=", "格式目录库简写", "同 library=。"),
            e("cntlin=", "从表导入格式", "通过包含 fmtname/start/label 的数据集批量创建格式。"),
            e("cntlout=", "导出格式至表", "将格式目录导出为 SAS 数据集。"),
            e("fmtlib", "打印格式内容", "列出格式目录下全部值映射。"),
        ],
        "export" => static_entries![
            e("data=", "待导出数据集", "指定要导出的 SAS 数据集。"),
            e("outfile=", "目标文件路径", "指定输出文件路径。"),
            e("dbms=", "文件类型", "xlsx / xls / csv / dlm / tab。"),
            e("replace", "覆盖已有文件", "目标存在时直接覆盖。"),
            e("label", "导出变量标签", "使用标签作为首行列头。"),
        ],
        "import" => static_entries![
            e("datafile=", "源文件路径", "指定要导入的外部文件。"),
            e("out=", "输出数据集", "指定生成的 SAS 数据集。"),
            e("dbms=", "文件类型", "xlsx / xls / csv / dlm / tab。"),
            e("replace", "覆盖已有表", "目标数据集存在时覆盖。"),
        ],
        "sgplot" => static_entries![
            e("data=", "输入数据集", "指定绘图数据源。"),
            e("noautolegend", "隐藏默认图例", "关闭自动生成的图例。"),
            e("noborder", "隐藏外边框", "移除图形外框线。"),
            e("pad=", "边距留白", "设置图形四周内边距。"),
            e("uniform=", "统一坐标轴", "group / xscale / yscale。"),
        ],
        "lifetest" => static_entries![
            e("data=", "输入数据集", "生存分析数据集。"),
            e("plots=", "生存图", "如 plots=survival(atrisk)。"),
            e("outsurv=", "输出生存曲线", "将 KM 估计值保存到数据集。"),
            e("method=", "估计方法", "km / pl / act / lt。"),
            e("conftype=", "置信区间变换", "loglog / log / linear / asin。"),
            e("alpha=", "显著性水平", "默认 0.05。"),
        ],
        "phreg" => static_entries![
            e("data=", "输入数据集", "Cox 回归数据集。"),
            e("plots=", "生存/HR 图", "绘制风险比或生存函数图。"),
            e("alpha=", "显著性水平", "默认 0.05。"),
            e("ties=", "结处理方法", "efron / breslow / exact / discrete。"),
        ],
        "logistic" => static_entries![
            e("data=", "输入数据集", "Logistic 回归数据集。"),
            e("descending", "降序建模", "默认对较大值事件建模。"),
            e("alpha=", "显著性水平", "默认 0.05。"),
            e("noprint", "静默执行", "不打印报表。"),
        ],
        "mixed" | "glm" => static_entries![
            e("data=", "输入数据集", "建模数据集。"),
            e("method=", "估计方法", "reml / ml / type3 (mixed)。"),
            e("alpha=", "显著性水平", "默认 0.05。"),
            e("noprint", "静默执行", "不打印报表。"),
        ],
        "ttest" => static_entries![
            e("data=", "输入数据集", "t 检验数据集。"),
            e("alpha=", "显著性水平", "默认 0.05。"),
            e("sides=", "检验侧别", "2 / U / L。"),
            e("h0=", "零假设值", "指定 H0 均值或差值。"),
            e("plots=", "诊断图", "none / all / summary。"),
        ],
        "npar1way" => static_entries![
            e("data=", "输入数据集", "非参数检验数据集。"),
            e("wilcoxon", "Wilcoxon 检验", "两样本秩和/Kruskal-Wallis 检验。"),
            e("median", "中位数检验", "中位数评分检验。"),
            e("correct=", "连续性校正", "yes / no。"),
        ],
        "corr" => static_entries![
            e("data=", "输入数据集", "相关性分析数据集。"),
            e("pearson", "Pearson 相关", "默认参数相关系数。"),
            e("spearman", "Spearman 秩相关", "非参数秩相关系数。"),
            e("kendall", "Kendall Tau", "Kendall 秩相关系数。"),
            e("nomiss", "成列删除缺失", "仅使用所有变量都非缺失的观测。"),
            e("nosimple", "隐藏简单统计", "不打印 N/Mean/SD。"),
        ],
        "tabulate" => static_entries![
            e("data=", "输入数据集", "制表数据集。"),
            e("missing", "缺失作为独立组", "将 class 缺失值纳入表格。"),
            e("order=", "类别排序", "internal / formatted / freq / data。"),
            e("format=", "默认单元格格式", "设置表内统计量默认格式。"),
        ],
        "append" => static_entries![
            e("base=", "目标主表", "追加记录的目标数据集。"),
            e("data=", "来源子表", "要追加的数据集。"),
            e("force", "强制追加", "允许长度或变量不完全一致时强制追加。"),
        ],
        "copy" => static_entries![
            e("in=", "源逻辑库", "复制来源逻辑库。"),
            e("out=", "目标逻辑库", "复制目标逻辑库。"),
            e("memtype=", "成员类型", "data / view / catalog / all。"),
            e("move", "移动而非复制", "复制成功后删除源成员。"),
        ],
        _ => static_entries![
            e("data=", "输入数据集", "指定过程步输入数据集。"),
            e("out=", "输出数据集", "指定过程步输出数据集。"),
            e("noprint", "不打印输出", "抑制过程步报表输出。"),
        ],
    }
}

fn proc_body_statements(proc_name: &str) -> &'static [Entry] {
    match proc_name {
        "sql" => static_entries![
            e("select", "SQL 查询", "select col1, col2 from ds where ...;"),
            e("create table", "建表", "create table out as select * from in;"),
            e("create view", "建视图", "create view v as select * from in;"),
            e("insert into", "插入行", "insert into ds values(...);"),
            e("update", "更新行", "update ds set x=1 where ...;"),
            e("delete from", "删除行", "delete from ds where ...;"),
            e("drop table", "删表", "drop table ds;"),
            e("drop view", "删视图", "drop view v;"),
            e("alter table", "改表结构", "alter table ds add/modify/drop ...;"),
            e("describe table", "查看表结构", "在日志打印 CREATE TABLE 语句。"),
            e("quit;", "退出 SQL", "结束 PROC SQL。"),
        ],
        "sort" => static_entries![
            e("by", "排序键", "by usubjid visitnum;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC SORT。"),
        ],
        "compare" => static_entries![
            e("id", "匹配主键", "id usubjid visitnum;"),
            e("var", "基准比较变量", "var col1 col2;"),
            e("with", "目标比较变量", "当两侧变量名不同时与 var 配对。"),
            e("by", "分组比较", "by trt;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC COMPARE。"),
        ],
        "freq" => static_entries![
            e("tables", "定义频数表", "tables var1*var2 / chisq nocum nopercent;"),
            e("by", "分组", "by grp;"),
            e("weight", "权重", "weight cnt;"),
            e("where", "筛选条件", "where cond;"),
            e("format", "格式", "format var fmt.;"),
            e("exact", "精确检验", "exact fisher;"),
            e("output", "输出统计表", "output out=stats chisq fisher;"),
            e("run;", "执行", "提交执行 PROC FREQ。"),
        ],
        "means" | "summary" => static_entries![
            e("class", "分类变量", "class trt visit;"),
            e("var", "分析变量", "var aval chg;"),
            e("by", "分组", "by paramcd;"),
            e("where", "筛选条件", "where cond;"),
            e("types", "交叉组合", "types () trt visit trt*visit;"),
            e("ways", "交叉阶数", "ways 1 2;"),
            e("freq", "频数变量", "freq n;"),
            e("weight", "权重变量", "weight w;"),
            e("format", "格式", "format trt trtf.;"),
            e("output", "输出汇总表", "output out=sum mean= sd= median= / autoname;"),
            e("run;", "执行", "提交执行过程步。"),
        ],
        "transpose" => static_entries![
            e("by", "分组主键", "by usubjid;"),
            e("id", "新列名来源", "id visit;"),
            e("idlabel", "新列标签来源", "idlabel visit_lbl;"),
            e("var", "待转置变量", "var aval;"),
            e("copy", "直接保留变量", "copy trt;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC TRANSPOSE。"),
        ],
        "report" => static_entries![
            e("column", "定义输出列", "column grp ('组头' col1 col2);"),
            e("define", "定义列属性", "define var / display|group|order|across|analysis|computed;"),
            e("compute", "计算块", "compute before|after|var; ... endcomp;"),
            e("endcomp;", "结束计算块", "结束 compute 块。"),
            e("break", "分组小计/分页", "break after grp / summarize page;"),
            e("rbreak", "总计", "rbreak after / summarize;"),
            e("by", "分组分页", "by param;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC REPORT。"),
        ],
        "print" => static_entries![
            e("var", "打印变量", "var col1 col2;"),
            e("id", "标识列", "替代 Obs 列作为行首标识。"),
            e("by", "分组", "by grp;"),
            e("sum", "求和列", "sum amt;"),
            e("sumby", "小计列", "sumby grp;"),
            e("where", "筛选条件", "where cond;"),
            e("format", "格式", "format dt date9.;"),
            e("run;", "执行", "提交执行 PROC PRINT。"),
        ],
        "datasets" => static_entries![
            e("modify", "修改属性", "modify ds; rename ...; label ...; format ...;"),
            e("delete", "删除成员", "delete ds1 ds2;"),
            e("change", "重命名数据集", "change old=new;"),
            e("copy", "复制成员", "copy out=lib2; select ds;"),
            e("select", "选择成员", "配合 copy 使用。"),
            e("exclude", "排除成员", "配合 copy 使用。"),
            e("rename", "重命名变量", "在 modify 下重命名变量。"),
            e("label", "修改标签", "在 modify 下修改变量标签。"),
            e("format", "修改格式", "在 modify 下修改变量格式。"),
            e("attrib", "修改属性", "在 modify 下修改变量属性。"),
            e("contents", "查看属性", "contents data=ds;"),
            e("quit;", "退出", "结束 PROC DATASETS。"),
        ],
        "format" => static_entries![
            e("value", "输出数值/字符格式", "value fmtname 1='A' 2='B';"),
            e("invalue", "输入格式", "invalue fmtname 'A'=1 'B'=2;"),
            e("picture", "模板格式", "picture pct low-high='009.9%';"),
            e("select", "选择格式", "select fmt1 fmt2;"),
            e("run;", "执行", "提交执行 PROC FORMAT。"),
        ],
        "sgplot" => static_entries![
            e("scatter", "散点图", "scatter x=x y=y / group=grp;"),
            e("series", "折线图", "series x=x y=y / group=grp markers;"),
            e("vbar", "垂直柱状图", "vbar cat / response=val stat=mean group=grp;"),
            e("hbar", "水平柱状图", "hbar cat / response=val;"),
            e("vbox", "垂直箱线图", "vbox val / category=grp;"),
            e("hbox", "水平箱线图", "hbox val / category=grp;"),
            e("histogram", "直方图", "histogram val;"),
            e("density", "密度曲线", "density val / type=kernel;"),
            e("step", "阶梯图", "step x=time y=surv / group=trt;"),
            e("highlow", "误差/森林区间图", "highlow y=id low=lcl high=ucl;"),
            e("band", "置信带", "band x=x lower=l upper=u;"),
            e("refline", "参考线", "refline 0 / axis=y lineattrs=(pattern=dash);"),
            e("xaxis", "X 轴属性", "xaxis label='...' values=(...);"),
            e("yaxis", "Y 轴属性", "yaxis label='...' min=0;"),
            e("keylegend", "图例", "keylegend / location=outside position=bottom;"),
            e("styleattrs", "样式配色", "styleattrs datacontrastcolors=(blue red);"),
            e("run;", "执行", "提交执行 PROC SGPLOT。"),
        ],
        "lifetest" => static_entries![
            e("time", "生存时间与删失", "time aval * cnsr(1);"),
            e("strata", "分层变量", "strata trtp / test=logrank;"),
            e("by", "分组", "by param;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC LIFETEST。"),
        ],
        "phreg" | "logistic" | "mixed" | "glm" => static_entries![
            e("class", "分类变量", "class trtp(ref='Placebo');"),
            e("model", "模型公式", "model y = trtp age / rl;"),
            e("lsmeans", "最小二乘均值", "lsmeans trtp / pdiff cl;"),
            e("contrast", "线性对比", "contrast 'label' trtp 1 -1;"),
            e("estimate", "参数估计", "estimate 'label' trtp 1 -1;"),
            e("repeated", "重复测量", "repeated visit / subject=usubjid type=un;"),
            e("random", "随机效应", "random intercept / subject=usubjid;"),
            e("hazardratio", "风险比", "hazardratio trtp;"),
            e("oddsratio", "比值比", "oddsratio trtp;"),
            e("by", "分组", "by param;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行建模过程步。"),
        ],
        "ttest" | "npar1way" => static_entries![
            e("class", "分组变量", "class trtp;"),
            e("var", "分析变量", "var chg;"),
            e("paired", "配对检验", "paired base*post;"),
            e("by", "分组", "by param;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行检验过程步。"),
        ],
        "corr" => static_entries![
            e("var", "分析变量", "var x y;"),
            e("with", "交叉相关变量", "with z;"),
            e("partial", "偏相关控制变量", "partial age;"),
            e("by", "分组", "by grp;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC CORR。"),
        ],
        "univariate" => static_entries![
            e("var", "分析变量", "var aval;"),
            e("class", "分类变量", "class trtp;"),
            e("by", "分组", "by param;"),
            e("histogram", "直方图", "histogram aval / normal;"),
            e("output", "输出分位数", "output out=stats p25= median= p75=;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC UNIVARIATE。"),
        ],
        "tabulate" => static_entries![
            e("class", "分类变量", "class trtp sex;"),
            e("var", "分析变量", "var age aval;"),
            e("table", "定义表格布局", "table row_expr, col_expr;"),
            e("keylabel", "统计量标签", "keylabel n='例数' mean='均值';"),
            e("by", "分组", "by param;"),
            e("where", "筛选条件", "where cond;"),
            e("run;", "执行", "提交执行 PROC TABULATE。"),
        ],
        "copy" => static_entries![
            e("select", "选择成员", "select ds1 ds2;"),
            e("exclude", "排除成员", "exclude tmp;"),
            e("run;", "执行", "提交执行 PROC COPY。"),
        ],
        "export" | "import" => static_entries![
            e("sheet=", "工作表名", "XLSX 导入/导出指定 Sheet 名。"),
            e("getnames=", "首行作为列名", "yes / no（IMPORT）。"),
            e("guessingrows=", "类型推断行数", "如 guessingrows=max（IMPORT）。"),
            e("delimiter=", "分隔符", "如 delimiter=','（DLM）。"),
            e("putnames=", "导出列名", "yes / no（EXPORT）。"),
            e("run;", "执行", "提交执行。"),
        ],
        _ => static_entries![
            e("var", "变量列表", "var x y;"),
            e("by", "分组变量", "by grp;"),
            e("class", "分类变量", "class grp;"),
            e("where", "筛选条件", "where cond;"),
            e("format", "变量格式", "format var fmt.;"),
            e("output", "输出数据集", "output out=ds;"),
            e("run;", "执行", "提交执行过程步。"),
        ],
    }
}

#[derive(Clone, Debug)]
struct LexTok<'a> {
    text: &'a str,
    end: usize,
    is_word: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LexState {
    Code,
    InComment,
    InSingleString,
    InDoubleString,
    InData,
}

fn scan_prefix(code: &str) -> (Vec<LexTok<'_>>, LexState) {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut toks = Vec::new();
    let mut i = 0usize;
    let mut prev_sig = b';';

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            let ch = code[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch != '\u{feff}' && !ch.is_whitespace() {
                prev_sig = b;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return (toks, LexState::InComment);
            }
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i < len {
                if bytes[i] == b';' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return (toks, LexState::InComment);
            }
            continue;
        }
        if b == b'*' && prev_sig == b';' {
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b';' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return (toks, LexState::InComment);
            }
            prev_sig = b';';
            continue;
        }
        if b == b'\'' || b == b'"' {
            let quote = b;
            let start = i;
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return (
                    toks,
                    if quote == b'\'' {
                        LexState::InSingleString
                    } else {
                        LexState::InDoubleString
                    },
                );
            }
            toks.push(LexTok {
                text: &code[start..i],
                end: i,
                is_word: false,
            });
            prev_sig = quote;
            continue;
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'&' | b'.' | b'%') {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'&' | b'.'))
            {
                i += 1;
            }
            toks.push(LexTok {
                text: &code[start..i],
                end: i,
                is_word: true,
            });
            if prev_sig == b';'
                && let Some((data, closed)) = crate::syntax::inline_data(code, i, &code[start..i].to_ascii_lowercase())
            {
                toks.push(LexTok { text: ";", end: data.start, is_word: false });
                if !closed { return (toks, LexState::InData); }
                i = data.end;
                continue;
            }
            prev_sig = b'a';
            continue;
        }
        toks.push(LexTok {
            text: &code[i..i + 1],
            end: i + 1,
            is_word: false,
        });
        prev_sig = b;
        i += 1;
    }

    (toks, LexState::Code)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StepKind {
    TopLevel,
    DataStep,
    ProcHeader(String),
    ProcBody(String),
}

struct DocSymbols {
    libraries: Vec<String>,
    datasets: Vec<String>,
    macros: Vec<String>,
    macro_vars: Vec<String>,
    step_kind: StepKind,
    step_datasets: Vec<(String, String)>,
    step_vars: Vec<String>,
    sql_sources: Vec<SqlSource>,
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}

fn split_ds_ref(raw: &str) -> Option<(String, String)> {
    let s = raw.trim().trim_end_matches('.');
    if s.is_empty() || s.contains('&') || s.contains('%') {
        return None;
    }
    let (lib, name) = match s.split_once('.') {
        Some((l, n)) => (l.trim(), n.trim()),
        None => ("WORK", s),
    };
    if !valid_ident(lib) || !valid_ident(name) {
        return None;
    }
    Some((lib.to_ascii_uppercase(), name.to_ascii_uppercase()))
}

struct SqlSource {
    qualifier: String,
    dataset: (String, String),
}

// SELECT 列表通常在 FROM 之前。只扫描当前语句、当前子查询及集合运算的当前分支。
fn sql_sources(tokens: &[LexTok], cursor: usize) -> Vec<SqlSource> {
    let pos = tokens.partition_point(|t| t.end <= cursor);
    let start = tokens[..pos].iter().rposition(|t| t.text == ";").map_or(0, |i| i + 1);
    let mut opens = Vec::new();
    for i in start..pos {
        match tokens[i].text {
            "(" => opens.push(i),
            ")" => { opens.pop(); }
            _ => {}
        }
    }
    let start = opens.into_iter().rev().find(|i| tokens.get(i + 1)
        .is_some_and(|t| t.text.eq_ignore_ascii_case("select"))).map_or(start, |i| i + 1);
    let mut level = Vec::new();
    let mut depth = 0usize;
    for tok in &tokens[start..] {
        match tok.text {
            ";" => break,
            ")" if depth == 0 => break,
            ")" => depth -= 1,
            "(" => {
                if depth == 0 { level.push("("); }
                depth += 1;
            }
            _ if depth != 0 => {}
            word if matches!(word.to_ascii_lowercase().as_str(), "union" | "except" | "intersect") => {
                if tok.end > cursor { break; }
                level.clear();
            }
            word => level.push(word),
        }
    }
    let mut sources = Vec::new();
    let mut in_from = false;
    for (i, word) in level.iter().enumerate() {
        match word.to_ascii_lowercase().as_str() {
            "from" | "join" => in_from = true,
            "," if in_from => {}
            "where" | "group" | "order" | "having" => break,
            _ => continue,
        }
        let Some(raw) = level.get(i + 1) else { continue };
        if raw.ends_with('.') { continue; }
        let Some(dataset) = split_ds_ref(raw) else { continue };
        let mut next = i + 2;
        if level.get(next) == Some(&"(") { next += 1; } // 数据集选项
        if level.get(next).is_some_and(|s| s.eq_ignore_ascii_case("as")) { next += 1; }
        let qualifier = level.get(next).filter(|s| valid_ident(s) && !matches!(
            s.to_ascii_lowercase().as_str(), "left" | "right" | "inner" | "outer" | "full" | "cross"
                | "natural" | "join" | "on" | "where" | "group" | "having" | "order" | "as"
        )).map_or_else(|| dataset.1.clone(), |s| s.to_string());
        sources.push(SqlSource { qualifier, dataset });
    }
    sources
}

fn collect_doc_symbols(
    doc_text: &str,
    before_toks: &[LexTok],
    cursor: usize,
    exclude_range: Option<Range<usize>>,
) -> DocSymbols {
    let full = (cursor < doc_text.len()).then(|| scan_prefix(doc_text).0);
    let all_toks = full.as_deref().unwrap_or(before_toks);
    let mut libraries = Vec::new();
    let mut lib_seen = HashSet::new();
    let mut macros = Vec::new();
    let mut macro_seen = HashSet::new();
    let mut macro_vars = Vec::new();
    let mut mv_seen = HashSet::new();

    let push_lib = |libs: &mut Vec<String>, seen: &mut HashSet<String>, name: &str| {
        if valid_ident(name) && seen.insert(name.to_ascii_uppercase()) {
            libs.push(name.to_ascii_uppercase());
        }
    };
    let push_macro = |out: &mut Vec<String>, seen: &mut HashSet<String>, name: &str| {
        if valid_ident(name) && seen.insert(name.to_ascii_lowercase()) {
            out.push(name.to_string());
        }
    };
    let push_mv = |out: &mut Vec<String>, seen: &mut HashSet<String>, name: &str| {
        let clean = name.trim_start_matches(['&', ':']).trim_end_matches('.');
        if valid_ident(clean) && seen.insert(clean.to_ascii_lowercase()) {
            out.push(clean.to_string());
        }
    };

    // 扫描全文件 libname / %macro / %let / %global / %local / call symputx / into :var
    let mut stmt_start = true;
    let mut i = 0usize;
    while i < all_toks.len() {
        let t = &all_toks[i];
        if t.text == ";" {
            stmt_start = true;
            i += 1;
            continue;
        }
        let lower = t.text.to_ascii_lowercase();
        if stmt_start && lower == "libname" {
            if let Some(next) = all_toks.get(i + 1) {
                if next.is_word
                    && !matches!(
                        next.text.to_ascii_lowercase().as_str(),
                        "_all_" | "clear" | "list"
                    )
                {
                    push_lib(&mut libraries, &mut lib_seen, &next.text);
                }
            }
        } else if lower == "%macro" {
            if let Some(next) = all_toks.get(i + 1) {
                if next.is_word {
                    push_macro(&mut macros, &mut macro_seen, &next.text);
                    // 收集宏参数作为宏变量候选
                    if all_toks.get(i + 2).is_some_and(|p| p.text == "(") {
                        let mut j = i + 3;
                        let mut expect_param = true;
                        while j < all_toks.len() && all_toks[j].text != ")" && all_toks[j].text != ";" {
                            let pt = &all_toks[j];
                            if pt.text == "," {
                                expect_param = true;
                            } else if expect_param && pt.is_word {
                                push_mv(&mut macro_vars, &mut mv_seen, &pt.text);
                                expect_param = false;
                            }
                            j += 1;
                        }
                    }
                }
            }
        } else if lower == "%let" {
            if let Some(next) = all_toks.get(i + 1) {
                if next.is_word {
                    push_mv(&mut macro_vars, &mut mv_seen, &next.text);
                }
            }
        } else if lower == "%global" || lower == "%local" {
            let mut j = i + 1;
            while j < all_toks.len() && all_toks[j].text != ";" {
                if all_toks[j].is_word {
                    push_mv(&mut macro_vars, &mut mv_seen, &all_toks[j].text);
                }
                j += 1;
            }
        } else if lower == "into" {
            if let Some(next) = all_toks.get(i + 1) {
                if next.text == ":" {
                    if let Some(mv) = all_toks.get(i + 2) {
                        if mv.is_word {
                            push_mv(&mut macro_vars, &mut mv_seen, &mv.text);
                        }
                    }
                }
            }
        } else if lower == "call" {
            if let Some(rt) = all_toks.get(i + 1) {
                let rtl = rt.text.to_ascii_lowercase();
                if matches!(rtl.as_str(), "symput" | "symputx")
                    && all_toks.get(i + 2).is_some_and(|p| p.text == "(")
                {
                    if let Some(arg) = all_toks.get(i + 3) {
                        if arg.text.len() >= 2
                            && ((arg.text.starts_with('\'') && arg.text.ends_with('\''))
                                || (arg.text.starts_with('"') && arg.text.ends_with('"')))
                        {
                            let inner = &arg.text[1..arg.text.len() - 1];
                            push_mv(&mut macro_vars, &mut mv_seen, inner);
                        }
                    }
                }
            }
        }
        stmt_start = false;
        i += 1;
    }

    let datasets = match exclude_range {
        Some(r) if r.start < r.end && r.end <= doc_text.len() => {
            let mut masked = String::with_capacity(doc_text.len());
            masked.push_str(&doc_text[..r.start]);
            masked.extend(std::iter::repeat_n(' ', r.end - r.start));
            masked.push_str(&doc_text[r.end..]);
            extract_declared_datasets(&masked)
        }
        _ => extract_declared_datasets(doc_text),
    };

    // 分析光标所在步骤及该步骤引用的数据集/本地变量。
    let mut step_stmts: Vec<&[LexTok]> = Vec::new();
    let mut cur_start = 0usize;
    let mut last_step_start: Option<(usize, StepKind)> = None;
    let mut in_step = false;
    let mut s_idx = 0usize;
    while s_idx <= before_toks.len() {
        let at_end = s_idx == before_toks.len();
        if at_end || before_toks[s_idx].text == ";" {
            let slice = &before_toks[cur_start..s_idx];
            if let Some(first) = slice.first() {
                let kw = first.text.to_ascii_lowercase();
                if kw == "data" && slice.get(1).is_none_or(|t| t.text != "=") {
                    last_step_start = Some((step_stmts.len(), StepKind::DataStep));
                    in_step = true;
                } else if kw == "proc" {
                    let pname = slice
                        .get(1)
                        .filter(|t| t.is_word)
                        .map(|t| t.text.to_ascii_lowercase())
                        .unwrap_or_default();
                    let kind = if at_end {
                        StepKind::ProcHeader(pname)
                    } else {
                        StepKind::ProcBody(pname)
                    };
                    last_step_start = Some((step_stmts.len(), kind));
                    in_step = true;
                } else if !at_end && matches!(kw.as_str(), "run" | "quit") {
                    last_step_start = None;
                    in_step = false;
                }
            }
            if in_step || at_end {
                step_stmts.push(slice);
            }
            cur_start = s_idx + 1;
        }
        s_idx += 1;
    }

    let step_kind = last_step_start
        .as_ref()
        .map(|(_, k)| k.clone())
        .unwrap_or(StepKind::TopLevel);

    let mut step_datasets: Vec<(String, String)> = Vec::new();
    let mut ds_seen: HashSet<(String, String)> = HashSet::new();
    let mut push_ds = |raw: &str| {
        if let Some(pair) = split_ds_ref(raw) {
            if ds_seen.insert(pair.clone()) {
                step_datasets.push(pair);
            }
        }
    };

    let mut step_vars: Vec<String> = Vec::new();
    let mut var_seen: HashSet<String> = HashSet::new();
    let mut push_var = |raw: &str| {
        if valid_ident(raw)
            && !matches!(
                raw.to_ascii_lowercase().as_str(),
                "if" | "then" | "else" | "do" | "end" | "and" | "or" | "not" | "set" | "merge"
                    | "data" | "proc" | "run" | "quit" | "output" | "delete" | "missing" | "in"
            )
            && var_seen.insert(raw.to_ascii_lowercase())
        {
            step_vars.push(raw.to_string());
        }
    };

    let mut sql_sources_for_step = Vec::new();
    if matches!(&step_kind, StepKind::ProcBody(p) if p == "sql") {
        sql_sources_for_step = sql_sources(all_toks, cursor);
        for source in &sql_sources_for_step {
            if ds_seen.insert(source.dataset.clone()) { step_datasets.push(source.dataset.clone()); }
        }
    } else if let Some((start_si, _)) = last_step_start {
        for slice in &step_stmts[start_si..] {
            if slice.is_empty() {
                continue;
            }
            let first_kw = slice[0].text.to_ascii_lowercase();
            // 数据集选项 data=/base=/compare=/comp=
            let mut k = 0usize;
            while k + 2 < slice.len() {
                let opt = slice[k].text.to_ascii_lowercase();
                if step_kind != StepKind::DataStep && matches!(opt.as_str(), "data" | "base" | "compare" | "comp")
                    && slice[k + 1].text == "="
                    && slice[k + 2].is_word
                {
                    push_ds(&slice[k + 2].text);
                }
                k += 1;
            }
            if matches!(first_kw.as_str(), "set" | "merge" | "update" | "modify") {
                let mut depth = 0usize;
                for (i, tok) in slice.iter().enumerate().skip(1) {
                    if tok.text == "(" {
                        depth += 1;
                        continue;
                    }
                    if tok.text == ")" {
                        depth = depth.saturating_sub(1);
                        continue;
                    }
                    if !tok.is_word { continue; }
                    if slice[i - 1].text == "=" {
                        if i >= 2 && matches!((depth, slice[i - 2].text.to_ascii_lowercase().as_str()),
                            (0, "end" | "nobs" | "indsname" | "point") | (1, "in"))
                        {
                            push_var(tok.text);
                        }
                    } else if depth == 0 && !slice.get(i + 1).is_some_and(|t| t.text == "=") {
                        push_ds(tok.text);
                    }
                }
            }
            if matches!(first_kw.as_str(), "select" | "from" | "create")
                || slice.iter().any(|t| t.text.eq_ignore_ascii_case("from"))
            {
                let mut j = 0usize;
                while j + 1 < slice.len() {
                    let kw = slice[j].text.to_ascii_lowercase();
                    if matches!(kw.as_str(), "from" | "join") && slice[j + 1].is_word {
                        push_ds(&slice[j + 1].text);
                    }
                    j += 1;
                }
            }
            if matches!(first_kw.as_str(), "length" | "retain" | "input" | "attrib") {
                let mut j = 1usize;
                while j < slice.len() {
                    let t = &slice[j];
                    if t.is_word && !t.text.starts_with('$') {
                        let prev_is_eq = j > 0 && slice[j - 1].text == "=";
                        let is_num = t.text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
                        let attrib_option = first_kw == "attrib" && slice.get(j + 1).is_some_and(|t| t.text == "=");
                        if !prev_is_eq && !is_num && !attrib_option && !t.text.contains('.') {
                            push_var(&t.text);
                        }
                    }
                    j += 1;
                }
            } else if slice.len() >= 2 && slice[0].is_word && slice[1].text == "=" {
                push_var(&slice[0].text);
            } else if step_kind == StepKind::DataStep {
                for w in slice.windows(3) {
                    if w[2].text == "=" && matches!(w[0].text.to_ascii_lowercase().as_str(), "then" | "else" | "do") {
                        push_var(w[1].text);
                    }
                }
            }
        }
    }

    DocSymbols {
        libraries,
        datasets,
        macros,
        macro_vars,
        step_kind,
        step_datasets,
        step_vars,
        sql_sources: sql_sources_for_step,
    }
}

fn current_token_info(text_before: &str) -> (usize, String, bool) {
    let bytes = text_before.as_bytes();
    let end = bytes.len();
    let trailing_ws = end > 0 && bytes[end - 1].is_ascii_whitespace();
    if trailing_ws {
        return (end, String::new(), true);
    }
    let mut start = end;
    while start > 0 {
        let b = bytes[start - 1];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'&' | b'%') {
            start -= 1;
        } else {
            break;
        }
    }
    (start, text_before[start..end].to_string(), false)
}

fn is_dataset_option_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "data"
            | "out"
            | "base"
            | "compare"
            | "comp"
            | "dupout"
            | "dupsout"
            | "uniqueout"
            | "outstat"
            | "outest"
            | "outsurv"
            | "outp"
            | "cntlin"
            | "cntlout"
            | "table"
    )
}

fn is_dataset_stmt_keyword(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "set" | "merge" | "update" | "modify" | "from" | "join" | "into"
    )
}

fn is_var_stmt_keyword(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "var"
            | "by"
            | "id"
            | "class"
            | "keep"
            | "drop"
            | "retain"
            | "format"
            | "informat"
            | "length"
            | "label"
            | "tables"
            | "table"
            | "column"
            | "define"
            | "model"
            | "strata"
            | "time"
            | "weight"
            | "freq"
            | "with"
            | "copy"
            | "paired"
            | "where"
            | "sum"
            | "sumby"
            | "partial"
            | "idlabel"
    )
}

// 一次补全的候选通常共享两三个端点，不要逐项从文档开头重新计算行列。
struct CompletionDoc<'a> {
    source: &'a str,
    positions: RefCell<HashMap<usize, lsp_types::Position>>,
}

impl CompletionDoc<'_> {
    fn position(&self, offset: usize) -> lsp_types::Position {
        *self.positions.borrow_mut().entry(offset)
            .or_insert_with(|| byte_to_lsp_pos(self.source, offset))
    }
}

fn make_item(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    label: impl Into<String>,
    new_text: impl Into<String>,
    kind: CompletionItemKind,
    detail: impl Into<String>,
    doc: Option<&str>,
    sort_key: String,
) -> CompletionItem {
    let start_pos = doc_text.position(replace_start);
    let end_pos = doc_text.position(cursor);
    CompletionItem {
        label: label.into(),
        kind: Some(kind),
        detail: Some(detail.into()),
        documentation: doc.filter(|s| !s.is_empty()).map(|s| Documentation::String(s.to_string())),
        sort_text: Some(sort_key),
        filter_text: None,
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range: lsp_types::Range::new(start_pos, end_pos),
            new_text: new_text.into(),
        })),
        ..Default::default()
    }
}

fn match_score(name: &str, prefix_lower: &str) -> Option<u8> {
    if prefix_lower.is_empty() {
        return Some(0);
    }
    let nl = name.to_ascii_lowercase();
    if nl.starts_with(prefix_lower) {
        Some(0)
    } else if nl.contains(prefix_lower) {
        Some(1)
    } else {
        None
    }
}

fn build_entries(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    prefix: &str,
    lists: &[(u8, CompletionItemKind, &[Entry])],
    limit: usize,
) -> Vec<CompletionItem> {
    let p_lower = prefix.to_ascii_lowercase();
    let mut ranked: Vec<(u8, u8, String, CompletionItem)> = Vec::new();
    let mut seen = HashSet::new();
    for &(tier, kind, entries) in lists {
        for entry in entries {
            let key = entry.name.to_ascii_lowercase();
            let Some(score) = match_score(entry.name, &p_lower) else {
                continue;
            };
            if !seen.insert(key.clone()) {
                continue;
            }
            let item = make_item(
                doc_text,
                replace_start,
                cursor,
                entry.name,
                entry.name,
                kind,
                entry.detail,
                Some(entry.doc),
                format!("{score}{tier}_{key}"),
            );
            ranked.push((score, tier, key, item));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    ranked.into_iter().take(limit).map(|(_, _, _, item)| item).collect()
}

fn is_system_lib(lib_up: &str) -> bool {
    matches!(lib_up, "SASHELP" | "SASUSER") || lib_up.starts_with("MAPS")
}

fn build_dataset_items(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    prefix: &str,
    catalog: &mut DatasetCatalog,
    doc_syms: &DocSymbols,
    fetcher: Option<&CatalogFetcher>,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    if let Some((lib_raw, ds_prefix)) = prefix.split_once('.') {
        let lib_up = lib_raw.trim().to_ascii_uppercase();
        if !valid_ident(&lib_up) {
            return items;
        }
        if catalog.claim_library_load(&lib_up) {
            if let Some(f) = fetcher {
                f(CatalogFetch::Library(lib_up.clone()));
            }
        }
        let after_dot_start = replace_start + lib_raw.len() + 1;
        let p_lower = ds_prefix.to_ascii_lowercase();
        let mut names: Vec<(String, &'static str)> = Vec::new();
        if let Some(members) = catalog.members.get(&lib_up) {
            for m in members.iter() {
                names.push((m.clone(), "工作区数据集"));
            }
        }
        for ds in &doc_syms.datasets {
            if let Some((dl, dm)) = split_ds_ref(ds) {
                if dl == lib_up {
                    names.push((dm, "当前文件数据集"));
                }
            }
        }
        let mut ranked: Vec<(u8, String, CompletionItem)> = Vec::new();
        for (name, src) in names {
            let nl = name.to_ascii_lowercase();
            let Some(score) = match_score(&name, &p_lower) else {
                continue;
            };
            if !seen.insert(nl.clone()) {
                continue;
            }
            let detail = if src == "当前文件数据集" {
                src.to_string()
            } else {
                format!("{lib_up} 数据集")
            };
            let item = make_item(
                doc_text,
                after_dot_start,
                cursor,
                name.clone(),
                name,
                CompletionItemKind::STRUCT,
                detail,
                None,
                format!("{score}_{nl}"),
            );
            ranked.push((score, nl, item));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        return ranked.into_iter().take(120).map(|(_, _, i)| i).collect();
    }

    // 无 `.`：同时提供逻辑库（LIB.）与跨库数据集候选（优先级：WORK > 用户库 > 当前文件 > SASHELP/SASUSER）
    let p_lower = prefix.to_ascii_lowercase();
    let mut libs: Vec<String> = catalog.libraries.clone();
    for l in &doc_syms.libraries {
        if !libs.iter().any(|x| x.eq_ignore_ascii_case(l)) {
            libs.push(l.clone());
        }
    }
    if !libs.iter().any(|x| x.eq_ignore_ascii_case("WORK")) {
        libs.insert(0, "WORK".to_string());
    }
    libs.sort_by(|a, b| {
        let rank = |l: &str| {
            let u = l.to_ascii_uppercase();
            if u == "WORK" {
                0
            } else if !is_system_lib(&u) {
                1
            } else {
                2
            }
        };
        rank(a).cmp(&rank(b)).then(a.cmp(b))
    });

    for lib in &libs {
        let label = format!("{lib}.");
        if let Some(score) = match_score(&label, &p_lower) {
            if seen.insert(label.to_ascii_lowercase()) {
                items.push(make_item(
                    doc_text,
                    replace_start,
                    cursor,
                    label.clone(),
                    label,
                    CompletionItemKind::MODULE,
                    "逻辑库",
                    None,
                    format!("{score}0_{}", lib.to_ascii_lowercase()),
                ));
            }
        }
    }

    // 1. WORK 数据集
    #[allow(clippy::too_many_arguments)]
    fn push_lib_members(
        catalog: &DatasetCatalog,
        doc_text: &CompletionDoc<'_>,
        replace_start: usize,
        cursor: usize,
        p_lower: &str,
        lib_key: &str,
        tier: u8,
        cap: usize,
        seen: &mut HashSet<String>,
        items: &mut Vec<CompletionItem>,
    ) {
        let Some(members) = catalog.members.get(lib_key) else {
            return;
        };
        let mut added = 0usize;
        for m in members.iter() {
            let full = format!("{lib_key}.{m}");
            let matched = p_lower.is_empty()
                || full.to_ascii_lowercase().starts_with(p_lower)
                || m.to_ascii_lowercase().starts_with(p_lower)
                || full.to_ascii_lowercase().contains(p_lower);
            if !matched {
                continue;
            }
            if !seen.insert(full.to_ascii_lowercase()) {
                continue;
            }
            let score = if p_lower.is_empty()
                || m.to_ascii_lowercase().starts_with(p_lower)
                || full.to_ascii_lowercase().starts_with(p_lower)
            {
                0
            } else {
                1
            };
            items.push(make_item(
                doc_text,
                replace_start,
                cursor,
                full.clone(),
                full,
                CompletionItemKind::STRUCT,
                format!("{lib_key} 数据集"),
                None,
                format!("{score}{tier}_{}", m.to_ascii_lowercase()),
            ));
            added += 1;
            if added >= cap || items.len() >= 120 {
                return;
            }
        }
    }

    push_lib_members(catalog, doc_text, replace_start, cursor, &p_lower, "WORK", 1, 120, &mut seen, &mut items);

    // 2. 用户自定义逻辑库
    let mut user_libs: Vec<String> = catalog
        .members
        .keys()
        .filter(|l| *l != "WORK" && !is_system_lib(l))
        .cloned()
        .collect();
    user_libs.sort();
    for lib in &user_libs {
        if items.len() >= 120 {
            break;
        }
        push_lib_members(catalog, doc_text, replace_start, cursor, &p_lower, lib, 2, 120, &mut seen, &mut items);
    }

    // 3. 当前文件声明的数据集
    for ds in &doc_syms.datasets {
        if items.len() >= 120 {
            break;
        }
        if let Some(score) = match_score(ds, &p_lower) {
            if seen.insert(ds.to_ascii_lowercase()) {
                items.push(make_item(
                    doc_text,
                    replace_start,
                    cursor,
                    ds.clone(),
                    ds.clone(),
                    CompletionItemKind::STRUCT,
                    "当前文件数据集",
                    None,
                    format!("{score}3_{}", ds.to_ascii_lowercase()),
                ));
            }
        }
    }

    // 4. SASHELP / SASUSER 系统库（无前缀时限制条数，避免弹框过于庞大）
    let sys_cap = if p_lower.is_empty() { 50 } else { 120 };
    for sys_lib in ["SASHELP", "SASUSER"] {
        if items.len() >= 120 {
            break;
        }
        push_lib_members(catalog, doc_text, replace_start, cursor, &p_lower, sys_lib, 4, sys_cap, &mut seen, &mut items);
    }

    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items.truncate(120);
    items
}

fn format_col_detail(is_char: bool, length: usize, format: &str) -> String {
    let base = if length == 0 {
        if is_char { "字符变量".to_string() } else { "数值变量".to_string() }
    } else if is_char {
        format!("字符 ${length}")
    } else {
        format!("数值 {length}")
    };
    if format.is_empty() {
        base
    } else {
        format!("{base} · {format}")
    }
}

fn build_column_items(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    prefix: &str,
    datasets: &[(String, String)],
    doc_vars: &[String],
    catalog: &mut DatasetCatalog,
    fetcher: Option<&CatalogFetcher>,
) -> Vec<CompletionItem> {
    let p_lower = prefix.to_ascii_lowercase();
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for (lib, ds) in datasets {
        if catalog.claim_columns_load(lib, ds) {
            if let Some(f) = fetcher {
                f(CatalogFetch::Columns(lib.clone(), ds.clone()));
            }
        }
        if let Some(cols) = catalog.columns_for(lib, ds) {
            for col in cols {
                if let Some(score) = match_score(&col.name, &p_lower) {
                    if seen.insert(col.name.to_ascii_lowercase()) {
                        items.push(make_item(
                            doc_text,
                            replace_start,
                            cursor,
                            col.name.clone(),
                            col.name.clone(),
                            CompletionItemKind::FIELD,
                            format_col_detail(col.is_char, col.length, &col.format),
                            None,
                            format!("{score}0_{}", col.name.to_ascii_lowercase()),
                        ));
                    }
                }
            }
        }
    }

    for v in doc_vars {
        if let Some(score) = match_score(v, &p_lower) {
            if seen.insert(v.to_ascii_lowercase()) {
                items.push(make_item(
                    doc_text,
                    replace_start,
                    cursor,
                    v.clone(),
                    v.clone(),
                    CompletionItemKind::VARIABLE,
                    "当前步变量",
                    None,
                    format!("{score}1_{}", v.to_ascii_lowercase()),
                ));
            }
        }
    }

    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items.truncate(120);
    items
}

fn build_macro_var_items(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    prefix: &str,
    doc_vars: &[String],
) -> Vec<CompletionItem> {
    let amp_prefix = prefix.chars().take_while(|&c| c == '&').count();
    let name_part = &prefix[amp_prefix..];
    let p_lower = name_part.to_ascii_lowercase();
    let amp_str = if amp_prefix > 0 { &prefix[..amp_prefix] } else { "&" };
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for mv in doc_vars {
        if let Some(score) = match_score(mv, &p_lower) {
            if seen.insert(mv.to_ascii_lowercase()) {
                let text = format!("{amp_str}{mv}");
                items.push(make_item(
                    doc_text,
                    replace_start,
                    cursor,
                    text.clone(),
                    text,
                    CompletionItemKind::VARIABLE,
                    "当前文件宏变量",
                    None,
                    format!("{score}0_{}", mv.to_ascii_lowercase()),
                ));
            }
        }
    }
    for entry in AUTO_MACRO_VARS {
        let bare = entry.name.trim_start_matches('&');
        if let Some(score) = match_score(bare, &p_lower) {
            if seen.insert(bare.to_ascii_lowercase()) {
                let text = format!("{amp_str}{bare}");
                items.push(make_item(
                    doc_text,
                    replace_start,
                    cursor,
                    text.clone(),
                    text,
                    CompletionItemKind::CONSTANT,
                    entry.detail,
                    Some(entry.doc),
                    format!("{score}1_{}", bare.to_ascii_lowercase()),
                ));
            }
        }
    }
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items.truncate(80);
    items
}

fn find_enclosing_ds_option(stmt_toks: &[LexTok], allow_ds_assignment: bool) -> Option<(String, Option<String>)> {
    let mut depth = 0usize;
    let mut open_idx = None;
    for (i, tok) in stmt_toks.iter().enumerate() {
        if tok.text == "(" {
            if depth == 0 {
                open_idx = Some(i);
            }
            depth += 1;
        } else if tok.text == ")" {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                open_idx = None;
            }
        }
    }
    let idx = open_idx?;
    let owner = stmt_toks.get(idx.checked_sub(1)?)?;
    if !owner.is_word {
        return None;
    }
    // 检查 `(` 之前是否处于数据集上下文（set/merge/data=/out=/from/join/base=/compare=）
    let prev = idx.checked_sub(2).map(|p| &stmt_toks[p]);
    let in_ds_ctx = allow_ds_assignment && prev.is_some_and(|p| p.text == "=")
        && idx
            .checked_sub(3)
            .is_some_and(|k| is_dataset_option_name(&stmt_toks[k].text))
        || prev.is_some_and(|t| matches!(t.text.to_ascii_lowercase().as_str(), "from" | "join"))
        || (matches!(stmt_toks[0].text.to_ascii_lowercase().as_str(), "set" | "merge" | "update" | "modify" | "data")
            && !stmt_toks.get(1).is_some_and(|t| t.text == "="));
    if !in_ds_ctx {
        return None;
    }
    let inner_opt = stmt_toks[idx + 1..]
        .iter()
        .rev()
        .find(|t| matches!(t.text.to_ascii_lowercase().as_str(), "keep" | "drop" | "rename" | "where"))
        .map(|t| t.text.to_ascii_lowercase());
    Some((owner.text.to_owned(), inner_opt))
}

fn build_snippet_items(
    doc_text: &CompletionDoc<'_>,
    replace_start: usize,
    cursor: usize,
    prefix: &str,
    snippets: &[CodeSnippet],
    exact_only: bool,
) -> Vec<CompletionItem> {
    if snippets.is_empty() {
        return Vec::new();
    }
    let p_lower = prefix.to_ascii_lowercase();
    let mut items = Vec::new();
    for snippet in snippets {
        let trigger_lower = snippet.trigger.to_ascii_lowercase();
        if exact_only {
            if trigger_lower != p_lower {
                continue;
            }
            let detail = if snippet.description.is_empty() {
                "代码片段 (Tab)".to_string()
            } else {
                format!("代码片段 · {} (Tab)", snippet.description)
            };
            let doc = format!("```sas\n{}\n```", snippet.body);
            let new_text = expand_body_for_completion(doc_text.source, replace_start, &snippet.body);
            items.push(make_item(
                doc_text,
                replace_start,
                cursor,
                snippet.trigger.clone(),
                new_text,
                CompletionItemKind::SNIPPET,
                detail,
                Some(&doc),
                format!("000_{trigger_lower}"),
            ));
        } else if let Some(score) = match_score(&snippet.trigger, &p_lower) {
            let detail = if snippet.description.is_empty() {
                "代码片段 (Tab)".to_string()
            } else {
                format!("代码片段 · {} (Tab)", snippet.description)
            };
            let doc = format!("```sas\n{}\n```", snippet.body);
            let new_text = expand_body_for_completion(doc_text.source, replace_start, &snippet.body);
            items.push(make_item(
                doc_text,
                replace_start,
                cursor,
                snippet.trigger.clone(),
                new_text,
                CompletionItemKind::SNIPPET,
                detail,
                Some(&doc),
                format!("00{score}_{trigger_lower}"),
            ));
        }
    }
    items
}

/// SAS Enterprise Guide 风格上下文自动补全主入口（无自定义代码片段）。
#[cfg(test)]
pub fn build_sas_completion_items(
    doc_text: &str,
    cursor_offset: usize,
    invoked: bool,
    catalog: &mut DatasetCatalog,
    fetcher: Option<&CatalogFetcher>,
) -> Vec<CompletionItem> {
    build_sas_completion_items_with_snippets(doc_text, cursor_offset, invoked, catalog, &[], fetcher)
}

fn snippet_prefix_info(
    text_before: &str,
    replace_start: usize,
    prefix: &str,
    snippets: &[CodeSnippet],
) -> (usize, String) {
    if !snippets.is_empty() {
        let mut snip_start = text_before.len();
        for (idx, ch) in text_before.char_indices().rev() {
            if crate::snippets::is_trigger_char(ch) {
                snip_start = idx;
            } else {
                break;
            }
        }
        if snip_start < replace_start {
            let boundary_ok = snip_start == 0
                || text_before[..snip_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ';' | '(' | ',' | '='));
            if boundary_ok {
                let candidate = &text_before[snip_start..];
                let c_lower = candidate.to_ascii_lowercase();
                if snippets
                    .iter()
                    .any(|s| match_score(&s.trigger, &c_lower).is_some())
                {
                    return (snip_start, candidate.to_string());
                }
            }
        }
    }
    (replace_start, prefix.to_string())
}

/// SAS Enterprise Guide 风格上下文自动补全主入口（含用户代码片段）。
pub fn build_sas_completion_items_with_snippets(
    doc_text: &str,
    cursor_offset: usize,
    invoked: bool,
    catalog: &mut DatasetCatalog,
    snippets: &[CodeSnippet],
    fetcher: Option<&CatalogFetcher>,
) -> Vec<CompletionItem> {
    let mut cursor = cursor_offset.min(doc_text.len());
    while cursor > 0 && !doc_text.is_char_boundary(cursor) {
        cursor -= 1;
    }

    // 1. 词法扫描光标前文本，识别字符串 / 注释状态
    let text_before = &doc_text[..cursor];
    let (toks_before, lex_state) = scan_prefix(text_before);
    if lex_state == LexState::InData { return Vec::new(); }
    let doc = &CompletionDoc { source: doc_text, positions: Default::default() };
    let (replace_start, prefix, trailing_ws) = current_token_info(text_before);

    // 2. 优先处理注释载体注解补全（** @...; / /* @... */ / 裸 @）
    let ann_items = crate::annotations::build_completion_items(doc_text, cursor, catalog);
    if !ann_items.is_empty() {
        if invoked && matches!(lex_state, LexState::Code) {
            let (snip_start, snip_prefix) =
                snippet_prefix_info(text_before, replace_start, &prefix, snippets);
            let mut snippet_items = build_snippet_items(
                doc,
                snip_start,
                cursor,
                &snip_prefix,
                snippets,
                false,
            );
            snippet_items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
            snippet_items.extend(ann_items);
            return snippet_items;
        }
        return ann_items;
    }

    match lex_state {
        LexState::InData | LexState::InComment | LexState::InSingleString => return Vec::new(),
        LexState::InDoubleString => {
            if prefix.starts_with('&') {
                let doc_syms = collect_doc_symbols(doc_text, &toks_before, cursor, None);
                return build_macro_var_items(
                    doc,
                    replace_start,
                    cursor,
                    &prefix,
                    &doc_syms.macro_vars,
                );
            }
            return Vec::new();
        }
        LexState::Code => {}
    }

    // 3. 收集文档符号与当前语句 token（屏蔽正在输入的未完成标识符，避免把自身回显为数据集候选）
    let exclude = (!trailing_ws && !prefix.is_empty()).then_some(replace_start..cursor);
    let doc_syms = collect_doc_symbols(doc_text, &toks_before, cursor, exclude);
    let stmt_start_idx = toks_before
        .iter()
        .rposition(|t| t.text == ";")
        .map_or(0, |p| p + 1);
    let stmt_toks = &toks_before[stmt_start_idx..];

    // 去除正在输入的 token 自身，得到前面的已完成 token 切片
    let prior_toks: &[LexTok] = if !trailing_ws
        && !prefix.is_empty()
        && stmt_toks.last().is_some_and(|t| t.end == cursor)
    {
        &stmt_toks[..stmt_toks.len() - 1]
    } else {
        stmt_toks
    };

    let context_items = build_sas_code_context_items(
        doc,
        cursor,
        replace_start,
        &prefix,
        trailing_ws,
        invoked,
        prior_toks,
        &doc_syms,
        catalog,
        snippets,
        fetcher,
        !invoked,
    );
    if !invoked {
        return context_items;
    }

    let (snip_start, snip_prefix) =
        snippet_prefix_info(text_before, replace_start, &prefix, snippets);
    let mut snippet_items = build_snippet_items(
        doc,
        snip_start,
        cursor,
        &snip_prefix,
        snippets,
        false,
    );
    snippet_items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    snippet_items.extend(context_items);
    snippet_items
}

#[allow(clippy::too_many_arguments)]
fn build_sas_code_context_items(
    doc_text: &CompletionDoc<'_>,
    cursor: usize,
    replace_start: usize,
    prefix: &str,
    trailing_ws: bool,
    invoked: bool,
    prior_toks: &[LexTok],
    doc_syms: &DocSymbols,
    catalog: &mut DatasetCatalog,
    snippets: &[CodeSnippet],
    fetcher: Option<&CatalogFetcher>,
    include_snippets: bool,
) -> Vec<CompletionItem> {
    // 4. 宏变量 `&...`
    if prefix.starts_with('&') {
        return build_macro_var_items(
            doc_text,
            replace_start,
            cursor,
            prefix,
            &doc_syms.macro_vars,
        );
    }

    // 5. 宏语句 / 自定义宏调用 `%...`（同时包含以 `%` 开头的代码片段）
    if prefix.starts_with('%') {
        let p_lower = prefix[1..].to_ascii_lowercase();
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        if include_snippets {
            let pct_snippets: Vec<CodeSnippet> = snippets
                .iter()
                .filter(|s| s.trigger.starts_with('%'))
                .cloned()
                .collect();
            items.extend(build_snippet_items(
                doc_text,
                replace_start,
                cursor,
                prefix,
                &pct_snippets,
                false,
            ));
        }
        for m in &doc_syms.macros {
            if let Some(score) = match_score(m, &p_lower) {
                if seen.insert(m.to_ascii_lowercase()) {
                    let text = format!("%{m}");
                    items.push(make_item(
                        doc_text,
                        replace_start,
                        cursor,
                        text.clone(),
                        text,
                        CompletionItemKind::FUNCTION,
                        "当前文件宏",
                        None,
                        format!("{score}0_{}", m.to_ascii_lowercase()),
                    ));
                }
            }
        }
        items.extend(build_entries(
            doc_text,
            replace_start,
            cursor,
            prefix,
            &[(1, CompletionItemKind::KEYWORD, MACRO_ITEMS)],
            80,
        ));
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
        items.truncate(80);
        return items;
    }

    // 6. `PROC <prefix>` -> 过程步名称补全
    if prior_toks.len() == 1 && prior_toks[0].text.eq_ignore_ascii_case("proc") {
        return build_entries(
            doc_text,
            replace_start,
            cursor,
            &prefix,
            &[
                (0, CompletionItemKind::CLASS, CORE_PROCEDURES),
                (1, CompletionItemKind::CLASS, EXTRA_PROCEDURES),
            ],
            100,
        );
    }

    // 7. `ODS ...`
    if prior_toks
        .first()
        .is_some_and(|t| t.text.eq_ignore_ascii_case("ods"))
    {
        if prior_toks.len() == 1 {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[(0, CompletionItemKind::KEYWORD, ODS_STATEMENTS)],
                50,
            );
        }
        if invoked || !prefix.is_empty() || trailing_ws {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[
                    (0, CompletionItemKind::PROPERTY, ODS_DEST_OPTIONS),
                    (1, CompletionItemKind::KEYWORD, ODS_STATEMENTS),
                ],
                50,
            );
        }
    }

    // 8. `CALL <prefix>`
    if prior_toks
        .last()
        .is_some_and(|t| t.text.eq_ignore_ascii_case("call"))
    {
        return build_entries(
            doc_text,
            replace_start,
            cursor,
            &prefix,
            &[(0, CompletionItemKind::FUNCTION, CALL_ROUTINES)],
            40,
        );
    }

    // 9. 数据集选项 `ds(...)`（含 keep=/drop=/rename=/where= 列补全）
    let sql = matches!(&doc_syms.step_kind, StepKind::ProcBody(p) if p == "sql");
    // DATA 步及 SQL 表达式中的 BASE= 等是变量赋值或比较，不是 PROC 的表参数。
    let allow_ds_assignment = !sql && doc_syms.step_kind != StepKind::DataStep;
    if let Some((owner_ds, inner_opt)) = find_enclosing_ds_option(prior_toks, allow_ds_assignment) {
        let wants_cols = prior_toks.last().is_some_and(|t| {
            t.text == "="
                && prior_toks
                    .len()
                    >= 2
                && matches!(
                    prior_toks[prior_toks.len() - 2].text.to_ascii_lowercase().as_str(),
                    "keep" | "drop"
                )
        }) || matches!(inner_opt.as_deref(), Some("keep" | "drop" | "rename" | "where"))
            && prior_toks.last().is_some_and(|t| t.text != ",");
        if wants_cols {
            if let Some(pair) = split_ds_ref(&owner_ds) {
                let cols = build_column_items(
                    doc_text,
                    replace_start,
                    cursor,
                    &prefix,
                    &[pair],
                    &[],
                    catalog,
                    fetcher,
                );
                if !cols.is_empty() {
                    return cols;
                }
            }
        }
        if trailing_ws
            || !prefix.is_empty()
            || invoked
            || prior_toks.last().is_some_and(|t| t.text == "(")
        {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[(0, CompletionItemKind::PROPERTY, DATASET_OPTIONS)],
                40,
            );
        }
    }

    // 10. 数据集 / 逻辑库上下文（`opt=` 或 `set` / `merge` / `from` / `join` / `create table` / `data`）
    let after_ds_eq = allow_ds_assignment && prior_toks.len() >= 2
        && prior_toks.last().is_some_and(|t| t.text == "=")
        && is_dataset_option_name(&prior_toks[prior_toks.len() - 2].text);
    let after_ds_stmt = prior_toks.last().is_some_and(|t| {
        let kw = t.text.to_ascii_lowercase();
        is_dataset_stmt_keyword(&kw)
            || (kw == "data" && prior_toks.len() == 1)
            || (matches!(kw.as_str(), "table" | "view")
                && prior_toks.len() >= 2
                && matches!(
                    prior_toks[prior_toks.len() - 2].text.to_ascii_lowercase().as_str(),
                    "create" | "drop" | "alter" | "describe"
                ))
    });
    let first_kw = prior_toks.first().map(|t| t.text.to_ascii_lowercase()).unwrap_or_default();
    if matches!(first_kw.as_str(), "set" | "merge" | "update" | "modify") && prior_toks.len() > 1 {
        // 表选项内部的 = 不会终止多输入列表；END=、NOBS= 等不是数据集引用。
        let mut depth = 0usize;
        let mut parameter = false;
        for tok in prior_toks {
            match tok.text {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                "=" if depth == 0 => parameter = true,
                _ => {}
            }
        }
        if depth == 0 {
            if prior_toks.last().is_some_and(|t| t.text == "=") { return Vec::new(); }
            let mut items = if parameter { Vec::new() } else {
                build_dataset_items(doc_text, replace_start, cursor, prefix, catalog, doc_syms, fetcher)
            };
            let opts = match first_kw.as_str() {
                "set" => SET_OPTIONS,
                "merge" | "update" => &SET_OPTIONS[..1],
                _ => &[],
            };
            if !prefix.contains('.') {
                items.extend(build_entries(doc_text, replace_start, cursor, prefix,
                    &[(0, CompletionItemKind::PROPERTY, opts)], 8));
            }
            return items;
        }
    }

    if after_ds_eq || after_ds_stmt {
        return build_dataset_items(
            doc_text,
            replace_start,
            cursor,
            &prefix,
            catalog,
            &doc_syms,
            fetcher,
        );
    }

    // 别名优先于同名逻辑库；只替换点号后的列名前缀。
    if sql && let Some((name, column)) = prefix.split_once('.') {
        let mut matching = doc_syms.sql_sources.iter().filter(|s| s.qualifier.eq_ignore_ascii_case(name));
        if let Some(source) = matching.next() {
            if matching.next().is_some() { return Vec::new(); }
            return build_column_items(doc_text, cursor - column.len(), cursor, column,
                std::slice::from_ref(&source.dataset), &[], catalog, fetcher);
        }
    }

    // 11. `LIB.DATASET` 前缀兜底（用户直接输入了已存在的 `sashelp.c` 等）
    if let Some((lib_raw, _)) = prefix.split_once('.') {
        if catalog
            .libraries
            .iter()
            .any(|l| l.eq_ignore_ascii_case(lib_raw))
            || doc_syms
                .libraries
                .iter()
                .any(|l| l.eq_ignore_ascii_case(lib_raw))
        {
            return build_dataset_items(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                catalog,
                &doc_syms,
                fetcher,
            );
        }
    }

    // 12. 变量 / 列上下文
    let in_sql_clause = sql
        && matches!(
            first_kw.as_str(),
            "select" | "where" | "on" | "group" | "order" | "having" | "create"
        );
    let data_expr = doc_syms.step_kind == StepKind::DataStep
        && (matches!(first_kw.as_str(), "if" | "else" | "put" | "putlog" | "select" | "when" | "do")
            || prior_toks.get(1).is_some_and(|t| t.text == "="));
    let in_var_ctx = data_expr || in_sql_clause || is_var_stmt_keyword(&first_kw)
        || prior_toks
            .last()
            .is_some_and(|t| is_var_stmt_keyword(&t.text));
    if in_var_ctx && (trailing_ws || !prefix.is_empty() || invoked) {
        let mut items = build_column_items(
            doc_text,
            replace_start,
            cursor,
            &prefix,
            &doc_syms.step_datasets,
            &doc_syms.step_vars,
            catalog,
            fetcher,
        );
        if (data_expr || in_sql_clause) && (!prefix.is_empty() || invoked) {
            items.extend(build_entries(doc_text, replace_start, cursor, prefix,
                &[(2, CompletionItemKind::FUNCTION, SAS_FUNCTIONS)], 40));
        }
        if in_sql_clause && (!prefix.is_empty() || invoked) {
            items.extend(build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[(2, CompletionItemKind::KEYWORD, SQL_CLAUSES)],
                40,
            ));
        }
        if !items.is_empty() {
            return items;
        }
        if in_sql_clause {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[(0, CompletionItemKind::KEYWORD, SQL_CLAUSES)],
                40,
            );
        }
    }

    // 13. `PROC <name>` 过程头选项
    if let StepKind::ProcHeader(ref pname) = doc_syms.step_kind {
        if !pname.is_empty() && (invoked || !prefix.is_empty()) {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[(0, CompletionItemKind::PROPERTY, proc_header_options(pname))],
                60,
            );
        }
        return Vec::new();
    }

    // 14. `PROC <name>` 过程体语句（句首）
    if let StepKind::ProcBody(ref pname) = doc_syms.step_kind {
        if prior_toks.is_empty() && (invoked || !prefix.is_empty()) {
            let mut items = build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[
                    (0, CompletionItemKind::KEYWORD, proc_body_statements(pname)),
                    (1, CompletionItemKind::KEYWORD, GLOBAL_KEYWORDS),
                ],
                60,
            );
            if include_snippets && !prefix.contains('.') {
                let exact_only = !invoked && prefix.len() < 2;
                items.extend(build_snippet_items(
                    doc_text,
                    replace_start,
                    cursor,
                    prefix,
                    snippets,
                    exact_only,
                ));
            }
            items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
            items.truncate(60);
            return items;
        }
        if pname == "sql" && (invoked || prefix.len() >= 2) {
            return build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[
                    (0, CompletionItemKind::KEYWORD, SQL_CLAUSES),
                    (1, CompletionItemKind::FUNCTION, SAS_FUNCTIONS),
                ],
                60,
            );
        }
    }

    // 15. 通用兜底：仅在手动 Ctrl+Space 或至少输入 2 个字符时弹出，避免单字母或空格刷屏；
    //     句首/行首若存在精确匹配的代码片段仍允许弹出。
    let snippet_items = if include_snippets
        && prior_toks.is_empty()
        && !prefix.contains('.')
        && (invoked || !prefix.is_empty())
    {
        build_snippet_items(
            doc_text,
            replace_start,
            cursor,
            prefix,
            snippets,
            !invoked && prefix.len() < 2,
        )
    } else {
        Vec::new()
    };
    if !invoked && prefix.len() < 2 {
        return snippet_items;
    }

    let mut items = snippet_items;
    match doc_syms.step_kind {
        StepKind::DataStep => {
            items.extend(build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[
                    (0, CompletionItemKind::KEYWORD, DATA_STEP_STATEMENTS),
                    (1, CompletionItemKind::FUNCTION, SAS_FUNCTIONS),
                    (2, CompletionItemKind::KEYWORD, GLOBAL_KEYWORDS),
                ],
                80,
            ));
        }
        _ => {
            items.extend(build_entries(
                doc_text,
                replace_start,
                cursor,
                &prefix,
                &[
                    (0, CompletionItemKind::KEYWORD, GLOBAL_KEYWORDS),
                    (1, CompletionItemKind::KEYWORD, DATA_STEP_STATEMENTS),
                    (2, CompletionItemKind::FUNCTION, SAS_FUNCTIONS),
                ],
                80,
            ));
        }
    }
    if matches!(doc_syms.step_kind, StepKind::DataStep | StepKind::ProcBody(_)) {
        items.extend(build_column_items(
            doc_text,
            replace_start,
            cursor,
            &prefix,
            &doc_syms.step_datasets,
            &doc_syms.step_vars,
            catalog,
            fetcher,
        ));
    }
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items.truncate(80);
    items
}

/// 补全列表高亮器：忽略前导 `=` / `,` / `(` / 空白；补全项不含 `.` 时仅匹配点号后的前缀。
pub fn sas_completion_highlighter(query: &str, item: &CompletionItem) -> Vec<Range<usize>> {
    let trimmed = query.trim().trim_start_matches(['=', ',', '(', ' ', '\t']);
    let needle = if !item.label.contains('.') {
        trimmed.rsplit_once('.').map_or(trimmed, |(_, rest)| rest)
    } else {
        trimmed
    };
    highlight_contains(needle, item)
}

pub struct SasCompletionProvider {
    catalog: Arc<RwLock<DatasetCatalog>>,
    snippets: Arc<RwLock<Vec<CodeSnippet>>>,
    sender: Arc<RwLock<crate::sas::engine::CommandSender>>,
    request: RefCell<Arc<()>>,
}

impl SasCompletionProvider {
    pub fn new(
        catalog: Arc<RwLock<DatasetCatalog>>,
        snippets: Arc<RwLock<Vec<CodeSnippet>>>,
        sender: Arc<RwLock<crate::sas::engine::CommandSender>>,
    ) -> Self {
        Self { catalog, snippets, sender, request: Default::default() }
    }
}

impl CompletionProvider for SasCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        self.request.replace(Arc::new(()));
        let request = Arc::downgrade(&self.request.borrow());
        let invoked = trigger.trigger_kind == CompletionTriggerKind::INVOKED;
        let text = text.clone();
        let snippets = self.snippets.clone();
        let catalog = self.catalog.clone();
        let sender = self.sender.clone();
        let (Ok(cat), Ok(tx)) = (catalog.read(), sender.read()) else {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        };
        let mut snapshot = cat.completion_snapshot();
        let original = tx.clone();
        drop(cat);
        drop(tx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_| {
            let empty = || Ok(CompletionResponse::Array(Vec::new()));
            if !invoked && text.len() >= 128 * 1024 {
                executor.timer(std::time::Duration::from_millis(150)).await;
            }
            if request.strong_count() == 0 { return empty(); }
            let (items, snapshot) = executor.spawn(async move {
                let snippets = snippets.read().map(|s| s.clone()).unwrap_or_default();
                let items = build_sas_completion_items_with_snippets(
                    &text.to_string(), offset, invoked, &mut snapshot, &snippets, None,
                );
                (items, snapshot)
            }).await;
            // 回到界面线程才在真实目录去重；旧请求只能使用原发送端，不能跟随重连。
            if request.strong_count() == 0 || !sender.read().is_ok_and(|tx| tx.same_session(&original)) {
                return empty();
            }
            let Ok(mut cat) = catalog.write() else { return empty(); };
            if !cat.apply_completion_requests(snapshot, |lib, ds| match ds {
                Some(name) => original.load_dataset_columns(lib, name),
                None => original.load_library(lib),
            }) { return empty(); }
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text.chars().any(|c| {
            matches!(c, '@' | '(' | ',' | '=' | '.' | '_' | '-' | '%' | '&' | ' ')
                || c.is_ascii_alphanumeric()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::ColumnMeta;
    use std::sync::Mutex;

    fn sample_catalog() -> DatasetCatalog {
        let mut cat = DatasetCatalog::default();
        cat.set_libraries(vec!["WORK".into(), "RAW".into(), "SASHELP".into()]);
        cat.set_members("WORK", vec!["DM1".into(), "AE1".into()]);
        cat.set_members("RAW", vec!["DM".into(), "AE".into()]);
        cat.set_members("SASHELP", vec!["CLASS".into(), "CARS".into()]);
        cat.set_columns(
            "SASHELP",
            "CLASS",
            vec![
                ColumnMeta {
                    name: "Name".into(),
                    is_char: true,
                    length: 8,
                    format: "".into(),
                },
                ColumnMeta {
                    name: "Sex".into(),
                    is_char: true,
                    length: 1,
                    format: "".into(),
                },
                ColumnMeta {
                    name: "Age".into(),
                    is_char: false,
                    length: 8,
                    format: "BEST12.".into(),
                },
            ],
        );
        cat
    }

    fn joined_catalog() -> DatasetCatalog {
        let mut cat = sample_catalog();
        cat.set_columns("RAW", "DM", vec![ColumnMeta {
            name: "Subject".into(), is_char: true, length: 12, format: String::new(),
        }]);
        cat
    }

    #[test]
    fn completion_input_list_after_nested_options_and_statement_parameters() {
        let mut cat = joined_catalog();
        for (tail, label) in [
            ("set sashelp.class(keep=age) ra", "RAW.DM"),
            ("merge sashelp.class(where=(age>10) in=a) raw.d", "DM"),
            ("merge sashelp.class(in=a) raw.dm(in=b) en", "end="),
            ("set sashelp.class(where=(sex='=')) no", "nobs="),
            ("set raw.dm end=last ind", "indsname="),
            ("merge sashelp.class(in=a) raw.dm(keep=su", "Subject"),
        ] {
            let doc = format!("data result; {tail}");
            let items = build_sas_completion_items(&doc, doc.len(), false, &mut cat, None);
            assert!(items.iter().any(|i| i.label == label), "{tail}: {items:?}");
        }
        let doc = "data result; set raw.dm end=";
        assert!(build_sas_completion_items(doc, doc.len(), false, &mut cat, None).is_empty());
    }

    #[test]
    fn completion_data_expression_uses_only_current_sources_and_local_variables() {
        let mut cat = joined_catalog();
        let doc = concat!("data old; obsolete=1; run; data test; input code $; attrib site length=$8; ",
            "merge sashelp.class(in=hasclass) raw.dm(in=hasdm) end=last; ",
            "if hasclass then found=1; total=age; if ");
        let requested = Arc::new(Mutex::new(Vec::new()));
        let slot = requested.clone();
        let fetcher: CatalogFetcher = Arc::new(move |q| slot.lock().unwrap().push(q));
        let items = build_sas_completion_items(doc, doc.len(), false, &mut cat, Some(&fetcher));
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        for expected in ["Age", "Subject", "hasclass", "hasdm", "last", "total", "found", "code", "site"] {
            assert!(labels.contains(&expected), "{expected}: {labels:?}");
        }
        assert!(!labels.contains(&"obsolete") && !labels.contains(&"length"));
        assert!(requested.lock().unwrap().is_empty());
        let doc = "data test; set raw.dm nobs=cnt; result=s";
        assert!(build_sas_completion_items(doc, doc.len(), false, &mut cat, None).iter().any(|i| i.label == "Subject"));
    }

    #[test]
    fn completion_sql_aliases_after_cursor_keep_utf16_edit_range() {
        let mut cat = joined_catalog();
        let prefix = "proc sql; create table r as select /* 中文\u{20000} */ a.Name, b.Su";
        let doc = format!("{prefix} from sashelp.class(keep=Name Age) as A left join raw.dm b on a.Name=b.Subject; quit;");
        let items = build_sas_completion_items(&doc, prefix.len(), false, &mut cat, None);
        assert_eq!(items.len(), 1);
        let Some(CompletionTextEdit::Edit(edit)) = &items[0].text_edit else { panic!() };
        assert_eq!(edit.new_text, "Subject");
        assert_eq!(edit.range.start, byte_to_lsp_pos(&doc, prefix.len() - 2));
        assert_eq!(edit.range.end, byte_to_lsp_pos(&doc, prefix.len()));
        let pos = doc.find("a.Name").unwrap() + 2;
        let cols = build_sas_completion_items(&doc, pos, false, &mut cat, None);
        assert_eq!(cols.len(), 3);
        assert!(cols.iter().any(|i| i.label == "Name"));
        assert!(cols.iter().all(|i| i.label != "Subject"));
    }

    #[test]
    fn completion_sql_sources_do_not_cross_query_boundaries() {
        let mut cat = joined_catalog();
        for (prefix, suffix, expected, absent) in [
            ("select * from raw.dm a; select a.", " from sashelp.class a;", "Age", "Subject"),
            ("select a.", " from raw.dm a where exists (select 1 from sashelp.class a);", "Subject", "Name"),
            ("select * from raw.dm a where exists (select a.", " from sashelp.class a);", "Age", "Subject"),
            ("select * from raw.dm union all select ", " from sashelp.class;", "Name", "Subject"),
            ("select 'from raw.dm a', /* join raw.dm a */ a.", " from sashelp.class a;", "Name", "Subject"),
            ("select raw.", " from sashelp.class x, raw.dm raw;", "Subject", "Name"),
        ] {
            let prefix = format!("proc sql; {prefix}");
            let doc = format!("{prefix}{suffix}");
            let items = build_sas_completion_items(&doc, prefix.len(), false, &mut cat, None);
            let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
            assert!(labels.contains(&expected) && !labels.contains(&absent), "{doc}: {labels:?}");
        }
    }

    #[test]
    fn completion_distinguishes_base_variable_from_proc_option_and_ambiguous_aliases() {
        let mut cat = joined_catalog();
        for (doc, label) in [
            ("data want; set raw.dm; base=su", "Subject"),
            ("data want; set raw.dm; base=strip(su", "Subject"),
            ("proc sql; select * from raw.dm x where base=upcase(x.su", "Subject"),
            ("proc compare base=raw.d", "DM"),
        ] {
            let items = build_sas_completion_items(doc, doc.len(), false, &mut cat, None);
            assert!(items.iter().any(|i| i.label == label), "{doc}: {items:?}");
        }
        let doc = "proc sql; select raw. from raw.dm raw join sashelp.class RAW on 1=1;";
        let pos = doc.find("raw.").unwrap() + 4;
        assert!(build_sas_completion_items(doc, pos, false, &mut cat, None).is_empty());
    }

    #[test]
    fn completion_sql_only_requests_the_qualified_source() {
        let mut cat = sample_catalog();
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let slot = fetched.clone();
        let fetcher: CatalogFetcher = Arc::new(move |q| slot.lock().unwrap().push(q));
        let doc = "proc sql; select a. from raw.dm a join raw.ae b on a.id=b.id;";
        for _ in 0..2 {
            let pos = doc.find("a.").unwrap() + 2;
            assert!(build_sas_completion_items(doc, pos, false, &mut cat, Some(&fetcher)).is_empty());
        }
        assert_eq!(*fetched.lock().unwrap(), vec![CatalogFetch::Columns("RAW".into(), "DM".into())]);
    }

    #[test]
    fn inline_data_is_not_code_and_large_documents_keep_full_context() {
        let mut cat = sample_catalog();
        for keyword in ["datalines", "cards", "lines", "parmcards"] {
            for (suffix, end) in [("", ";"), ("4", ";;;;")] {
                let data = format!("data real; {keyword}{suffix};\r\ndata bogus; %let false_var=x; %macro fake; ' \r\n** @Check");
                assert!(build_sas_completion_items(&data, data.len(), true, &mut cat, None).is_empty());
                let code = format!("{data}\r\n{end}\r\nrun; data after; run; proc c");
                let names = extract_declared_datasets(&code);
                assert!(!names.iter().any(|s| s.eq_ignore_ascii_case("bogus")));
                assert!(names.iter().any(|s| s.eq_ignore_ascii_case("after")));
                assert!(build_sas_completion_items(&code, code.len(), false, &mut cat, None)
                    .iter().any(|i| i.label == "compare"));
            }
        }
        let prefix = format!("%let far_start=1;\r\n{}/*中\u{20000}*/ %put ", "* 中文;\r\n".repeat(15000));
        let doc = format!("{prefix}&far;\r\n%let far_end=2;");
        let items = build_sas_completion_items(&doc, prefix.len() + 4, true, &mut cat, None);
        for label in ["&far_start", "&far_end"] {
            let item = items.iter().find(|i| i.label == label).unwrap();
            let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else { panic!() };
            assert_eq!(edit.range.start, byte_to_lsp_pos(&doc, prefix.len()));
            assert_eq!(edit.range.end, byte_to_lsp_pos(&doc, prefix.len() + 4));
            assert_eq!(edit.range.start.line, 15001);
        }
    }

    #[test]
    fn proc_prefix_suggests_matching_procedures() {
        let mut cat = sample_catalog();
        let items = build_sas_completion_items("proc c", 6, false, &mut cat, None);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels.first(), Some(&"compare"), "{labels:?}");
        assert!(labels.contains(&"contents"), "{labels:?}");
        assert!(labels.contains(&"corr"), "{labels:?}");
        assert!(!labels.contains(&"sort"), "{labels:?}");

        let all = build_sas_completion_items("proc ", 5, false, &mut cat, None);
        assert!(all.len() >= 50);
    }

    #[test]
    fn set_and_lib_dot_suggest_datasets_and_trigger_lazy_fetch() {
        let mut cat = sample_catalog();
        cat.set_libraries(vec!["WORK".into(), "RAW".into(), "SASHELP".into(), "UNLOADED".into()]);
        let fetches = Arc::new(Mutex::new(Vec::new()));
        let fetches_cb = fetches.clone();
        let fetcher: CatalogFetcher = Arc::new(move |req| {
            fetches_cb.lock().unwrap().push(req);
        });

        let items = build_sas_completion_items("data a;\n  set ", 14, false, &mut cat, Some(&fetcher));
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"WORK."));
        assert!(labels.contains(&"WORK.DM1"));
        assert!(labels.contains(&"RAW.AE"));
        assert!(labels.contains(&"SASHELP.CLASS"));

        // lib. prefix triggers lazy fetch once and replaces only after `.`
        let lib_items = build_sas_completion_items("set unloaded.", 13, false, &mut cat, Some(&fetcher));
        assert!(lib_items.is_empty());
        assert_eq!(*fetches.lock().unwrap(), vec![CatalogFetch::Library("UNLOADED".into())]);
        let _ = build_sas_completion_items("set unloaded.", 13, false, &mut cat, Some(&fetcher));
        assert_eq!(fetches.lock().unwrap().len(), 1);

        let help_items = build_sas_completion_items("set sashelp.cl", 14, false, &mut cat, None);
        assert_eq!(help_items.len(), 1);
        assert_eq!(help_items[0].label, "CLASS");
        match help_items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(edit) => {
                assert_eq!(edit.new_text, "CLASS");
                assert_eq!(edit.range.start.character, 12);
                assert_eq!(edit.range.end.character, 14);
            }
            _ => panic!("expected Edit"),
        }
    }

    #[test]
    fn dataset_options_columns_and_proc_header_body_work() {
        let mut cat = sample_catalog();
        let doc_opt = "data out; set sashelp.class(";
        let opt_items = build_sas_completion_items(doc_opt, doc_opt.len(), false, &mut cat, None);
        assert!(opt_items.iter().any(|i| i.label == "keep="));

        let doc_keep = "data out; set sashelp.class(keep=";
        let col_items = build_sas_completion_items(doc_keep, doc_keep.len(), false, &mut cat, None);
        let col_labels: Vec<&str> = col_items.iter().map(|i| i.label.as_str()).collect();
        assert!(col_labels.contains(&"Name"));
        assert!(col_labels.contains(&"Age"));

        let doc_sort_hdr = "proc sort data=sashelp.class n";
        let hdr_items = build_sas_completion_items(doc_sort_hdr, doc_sort_hdr.len(), false, &mut cat, None);
        assert!(hdr_items.iter().any(|i| i.label == "nodupkey"));

        let doc_sort_ds = "proc sort data=";
        let ds_items = build_sas_completion_items(doc_sort_ds, doc_sort_ds.len(), false, &mut cat, None);
        assert!(ds_items.iter().any(|i| i.label == "SASHELP.CLASS"));

        let doc_sort_body = "proc sort data=sashelp.class;\n  b";
        let body_items = build_sas_completion_items(doc_sort_body, doc_sort_body.len(), false, &mut cat, None);
        assert!(body_items.iter().any(|i| i.label == "by"));

        let doc_sql_var = "proc sort data=sashelp.class;\n  by ";
        let by_cols = build_sas_completion_items(doc_sql_var, doc_sql_var.len(), false, &mut cat, None);
        assert!(by_cols.iter().any(|i| i.label == "Name"));
    }

    #[test]
    fn macros_macro_vars_ods_call_annotations_and_no_spam() {
        let mut cat = sample_catalog();
        // Macros and macro vars
        let doc = "%macro my_mac(param=1); %mend;\n%let my_var = 42;\n%my";
        let m_items = build_sas_completion_items(doc, doc.len(), false, &mut cat, None);
        assert!(m_items.iter().any(|i| i.label == "%my_mac"));

        let dq = "%let my_var = 42;\n%put \"&my\";";
        let dq_pos = dq.find("&my").unwrap() + 3;
        let mv_items = build_sas_completion_items(dq, dq_pos, false, &mut cat, None);
        assert!(mv_items.iter().any(|i| i.label == "&my_var"));

        let sq = "%let my_var = 42;\n%put '&my';";
        let sq_pos = sq.find("&my").unwrap() + 3;
        assert!(build_sas_completion_items(sq, sq_pos, false, &mut cat, None).is_empty());

        // ODS & CALL
        assert!(build_sas_completion_items("ods r", 5, false, &mut cat, None)
            .iter()
            .any(|i| i.label == "rtf"));
        assert!(build_sas_completion_items("call sym", 8, false, &mut cat, None)
            .iter()
            .any(|i| i.label == "symputx"));

        // Annotation delegation still works
        assert!(build_sas_completion_items("** @Check", 9, false, &mut cat, None)
            .iter()
            .any(|i| i.label == "@CheckMaxLength"));

        // No-spam guard on stray 1-char identifier or space
        assert!(build_sas_completion_items("x", 1, false, &mut cat, None).is_empty());
        assert!(build_sas_completion_items("x ", 2, false, &mut cat, None).is_empty());
        assert!(!build_sas_completion_items("x", 1, true, &mut cat, None).is_empty());

        // UTF-8 BOM + Chinese does not panic
        let bom = "\u{feff}%put 中文;\nproc c";
        assert!(build_sas_completion_items(bom, bom.len(), false, &mut cat, None)
            .iter()
            .any(|i| i.label == "compare"));
    }

    #[test]
    fn snippets_appear_in_completion_and_respect_indent() {
        let mut cat = sample_catalog();
        let snippets = crate::snippets::default_snippets();
        let doc = "data _null_;\n    sql";
        let items = build_sas_completion_items_with_snippets(
            doc,
            doc.len(),
            false,
            &mut cat,
            &snippets,
            None,
        );
        let first = items.first().expect("snippet completion item");
        assert_eq!(first.label, "sql");
        assert_eq!(first.kind, Some(CompletionItemKind::SNIPPET));
        assert!(first.detail.as_deref().unwrap_or("").contains("代码片段"));
        match first.documentation.as_ref().unwrap() {
            Documentation::String(s) => assert!(s.contains("proc sql;")),
            _ => panic!("expected string doc"),
        }
        match first.text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(edit) => {
                assert_eq!(
                    edit.new_text,
                    "proc sql;\n        create table  as\n        select *\n        from ;\n    quit;"
                );
                assert_eq!(edit.range.start.line, 1);
                assert_eq!(edit.range.start.character, 4);
                assert_eq!(edit.range.end.character, 7);
            }
            _ => panic!("expected Edit"),
        }
        // 注释中不弹出代码片段
        let comment = "/* sql";
        assert!(build_sas_completion_items_with_snippets(
            comment,
            comment.len(),
            false,
            &mut cat,
            &snippets,
            None,
        )
        .is_empty());
    }

    #[test]
    fn ctrl_space_invoked_shows_all_snippets_at_top_across_all_contexts() {
        let mut cat = sample_catalog();
        let mut snippets: Vec<CodeSnippet> = (0..87)
            .map(|i| CodeSnippet {
                trigger: format!("snip_{i:02}"),
                description: format!("片段 {i}"),
                body: format!("/* snip {i} */"),
            })
            .collect();
        snippets.push(CodeSnippet {
            trigger: "%my_mac".into(),
            description: "宏片段".into(),
            body: "%my_mac(x=$0);".into(),
        });
        snippets.push(CodeSnippet {
            trigger: "@hdr".into(),
            description: "头部注释".into(),
            body: "/** header */".into(),
        });
        snippets.push(CodeSnippet {
            trigger: "my-snip".into(),
            description: "连字符片段".into(),
            body: "data _null_; run;".into(),
        });
        assert_eq!(snippets.len(), 90);

        // 空文件：90 个片段全部位于顶部且不被 80 条上限截断，后方保留常规 SAS 补全
        let empty = build_sas_completion_items_with_snippets("", 0, true, &mut cat, &snippets, None);
        let top_snips = empty
            .iter()
            .take_while(|i| i.kind == Some(CompletionItemKind::SNIPPET))
            .count();
        assert_eq!(top_snips, 90);
        assert!(empty.len() > 90);

        // 各类非句首/中间语句上下文：均在顶部展示全部 90 个片段，下方保留上下文补全
        for ctx in [
            "proc ",
            "data a;\n  set ",
            "proc sort data=sashelp.class ",
            "if x=1 then ",
            "data a\n",
        ] {
            let items = build_sas_completion_items_with_snippets(
                ctx,
                ctx.len(),
                true,
                &mut cat,
                &snippets,
                None,
            );
            let count = items
                .iter()
                .take_while(|i| i.kind == Some(CompletionItemKind::SNIPPET))
                .count();
            assert_eq!(count, 90, "context {ctx:?} should show all 90 snippets at top");
            assert!(items.len() > 90, "context {ctx:?} should keep SAS items below snippets");
        }

        // 前缀过滤：%my / @h / my- / snip_0
        for (input, expected_trigger, expected_start_col) in [
            ("%my", "%my_mac", 0),
            ("@h", "@hdr", 0),
            ("my-", "my-snip", 0),
            ("data a; my-", "my-snip", 8),
        ] {
            let items = build_sas_completion_items_with_snippets(
                input,
                input.len(),
                true,
                &mut cat,
                &snippets,
                None,
            );
            let first = items.first().expect("matching snippet");
            assert_eq!(first.label, expected_trigger, "input {input:?}");
            assert_eq!(first.kind, Some(CompletionItemKind::SNIPPET));
            match first.text_edit.as_ref().unwrap() {
                CompletionTextEdit::Edit(edit) => {
                    assert_eq!(edit.range.start.character, expected_start_col);
                    assert_eq!(edit.range.end.character, input.len() as u32);
                }
                _ => panic!("expected Edit"),
            }
            assert!(
                !items
                    .iter()
                    .any(|i| i.kind == Some(CompletionItemKind::SNIPPET) && i.label == "snip_86"),
                "non-matching snippet should be filtered out for {input:?}"
            );
        }

        // 注释和单引号字符串中即使手动 Ctrl+Space 也不弹出
        for blocked in ["/* sql", "'sql'"] {
            let pos = if blocked.starts_with('\'') { 3 } else { blocked.len() };
            assert!(
                build_sas_completion_items_with_snippets(
                    blocked, pos, true, &mut cat, &snippets, None
                )
                .is_empty()
            );
        }
    }
}
