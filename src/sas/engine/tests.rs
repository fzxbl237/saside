    use super::{
        parse_completion_catalog, parse_dataset_columns, parse_datasets, parse_libraries,
        query_libraries, read_metadata_log, user_code_arg,
    };

    #[test]
    fn disconnected_barrier_skips_queued_work_and_retires_old_senders() {
        use super::{Command, EngineEvent, EngineHandle, reject_disconnected};
        let (mut engine, commands, events) = EngineHandle::channels();
        let old = engine.command_sender();
        engine.submit("old;".into());
        let deferred = commands.recv().unwrap();
        engine.load_dataset("WORK", "A", 5);
        engine.submit("late;".into());
        engine.pause_session();
        engine.reset_libraries().unwrap();
        assert!(!engine.submit("too early;".into()));
        assert!(reject_disconnected(&deferred, &events));
        assert!(reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(!reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunSkipped)));
        assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunSkipped)));
        assert!(engine.events.try_recv().is_err());
        engine.resume_session(true);
        old.load_library("OLD");
        engine.command_sender().load_library("NEW");
        assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "NEW"));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn cancel_skips_deferred_and_buffered_runs_but_not_new_submissions() {
        use super::{Command, EngineEvent, EngineHandle, skip_cancelled_submit};
        let (engine, commands, events) = EngineHandle::channels();
        let replies = engine.events();
        assert!(engine.submit("a;".into()));
        let deferred = commands.try_recv().unwrap();
        assert!(engine.submit_debug("b;"));
        engine.cancel();
        assert!(engine.submit("c;".into()));
        for old in [deferred, commands.try_recv().unwrap()] {
            let Command::Submit { epoch, .. } = old else { panic!() };
            assert!(skip_cancelled_submit(epoch, &engine.run_epoch, &events));
            assert!(matches!(replies.try_recv(), Ok(EngineEvent::RunSkipped)));
        }
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        let Command::Submit { epoch, .. } = commands.try_recv().unwrap() else { panic!() };
        assert!(!skip_cancelled_submit(epoch, &engine.run_epoch, &events));
        assert!(replies.try_recv().is_err());
        drop(commands);
        assert!(!engine.submit("d;".into()));
    }

    #[test]
    fn iom_submit_strips_only_the_leading_bom() {
        let code = "\r\n  data _null_; putlog '中文\u{feff}内容'; run;\r\n";
        let with_bom = format!("\u{feff}{code}");
        assert_eq!(user_code_arg(&with_bom).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg(code).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg("\u{feff}").as_bstr().unwrap(), "");
    }

    #[test]
    fn convert_rtf_to_pdf_writes_local_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let rtf_path = dir.path().join("report.rtf");
        std::fs::write(
            &rtf_path,
            br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\pard\fs24 Hello\par}",
        )
        .unwrap();
        let pdf_path = super::convert_rtf_to_pdf(None, rtf_path.to_str().unwrap(), 7).unwrap();
        assert_eq!(pdf_path.file_name().unwrap(), "report.pdf");
        let bytes = std::fs::read(&pdf_path).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7"));
        let _ = std::fs::remove_dir_all(pdf_path.parent().unwrap());
    }

    #[test]
    fn debug_printto_only_replaces_log_targets() {
        let unchanged = concat!(
            "\u{feff}/* proc printto log=a; */ * don't redirect proc printto log=b;\n",
            "%* proc printto log=c; %put proc printto log=d;\n",
            "data a; x='a'';proc printto log=e;'; y=\"proc printto log=f;\"; run;\n",
            "data raw; input x $; cards4;\nproc printto log=raw;\n;;;;\nrun;\n",
            "proc printto print=lst new;run; proc printto;run;\n",
            "data x; lines=1;run;\n",
        );
        let input = format!("{unchanged}PrOc /*x*/ PrintTo\n print='a;b.lst' LOG = \"&dir.中文 test.log\" new;run;\nproc printto log=ref;run;\n%if &ok %then proc printto log=%sysfunc(pathname(abc)) print=out; run;");
        let expected = input.replace("\"&dir.中文 test.log\"", "log").replace("log=ref", "log=log")
            .replace("%sysfunc(pathname(abc))", "log");
        assert_eq!(super::debug_code(&input), expected);
        assert_eq!(super::debug_code(&expected), expected);
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_debug_printto_keeps_log_in_workspace() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(events.recv_blocking().unwrap(), EngineEvent::WorkspaceReady { .. }));
        let code = concat!(
            "filename dbg temp;\nproc printto log=dbg new; run;\n%put SASIDE_DEBUG_MARK;\nproc printto;run;\n",
            "%put NOTE: CHK_SAMPLE division by zero;\n%put NOTE: CHK_SAMPLE no observations;",
        );
        for visible in [false, true] {
            if visible { engine.submit_debug(code); } else { engine.submit(code.to_string()); }
            let mut log = String::new();
            loop {
                match events.recv_blocking().unwrap() {
                    EngineEvent::RunStarted { debug } => assert_eq!(debug, visible),
                    EngineEvent::LogChunk(chunk) => log.push_str(&chunk),
                    EngineEvent::RunFinished { log: tail, .. } => { log.push_str(&tail); break; }
                    event => panic!("{event:?}"),
                }
            }
            assert_eq!(log.lines().any(|l| l.trim() == "SASIDE_DEBUG_MARK"), visible, "{log}");
            let mut parser = crate::sas::log::LogStreamParser::for_run(visible);
            let mut lines = parser.push_chunk(&log);
            lines.extend(parser.finish());
            assert_eq!(parser.summary().errors, 0, "{log}");
            let hits: Vec<_> = lines.iter().filter(|l| l.text.trim_start().starts_with("NOTE: CHK_SAMPLE"))
                .map(|l| l.chklog).collect();
            assert_eq!(hits, [visible, false], "{log}");
        }
        engine.shutdown();
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_debug_printto_then_normal_writes_and_checks_log() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        use crate::sas::log::parse_log;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.log");
        let engine = EngineHandle::spawn();
        let events = engine.events();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(events.recv_blocking().unwrap(), EngineEvent::WorkspaceReady { .. }));
        let run = |code: &str, debug: bool| {
            if debug { engine.submit_debug(code); } else { engine.submit(code.to_string()); }
            let mut log = String::new();
            loop {
                match events.recv_blocking().unwrap() {
                    EngineEvent::RunStarted { debug: actual } => assert_eq!(actual, debug),
                    EngineEvent::LogChunk(chunk) => log.push_str(&chunk),
                    EngineEvent::RunFinished { log: tail, .. } => { log.push_str(&tail); break; }
                    event => panic!("{event:?}"),
                }
            }
            assert!(!log.contains("@SI:STATE"), "{log}");
            log
        };
        let setup = run(&format!(r#"
            options obs=120 syntaxcheck;
            %let logpath={};
            %macro m_chklog;
                data work.log;
                    infile "&logpath" truncover;
                    input line $char160.;
                run;
            %mend;
        "#, path.display()), false);
        assert_eq!(parse_log(&setup).1.errors, 0, "{setup}");
        let program = r#"
            proc printto log="&logpath" new; run;
            data _null_; putlog 'RUN_MARK'; run;
            proc printto; run;
            %m_chklog;
        "#;
        let has_line = |log: &str, text: &str| log.lines().any(|line| line.trim() == text);
        for (cc, marker) in [(0, "NORMAL_FIRST"), (4, "NORMAL_SECOND")] {
            let old = std::fs::read(&path).ok();
            let mut debug = program.replace("RUN_MARK", "DEBUG_ONLY");
            if cc == 4 {
                run("%let syscc=4;", false);
                debug.push_str("data _null_; set work.missing_table; run;");
            }
            // 首次检查宏读不到文件；第二次保留旧文件，另造一个真实 DATA 步错误。
            let log = run(&debug, true);
            assert!(has_line(&log, "DEBUG_ONLY") && parse_log(&log).1.errors > 0, "{log}");
            assert_eq!(std::fs::read(&path).ok(), old);
            let normal = format!(r#"
                %put START=&syscc|%sysfunc(getoption(obs))|%sysfunc(getoption(syntaxcheck));
                {}
                data _null_; set work.log; if strip(line)="{marker}" then putlog 'CHECKED={marker}'; run;
            "#, program.replace("RUN_MARK", marker));
            let log = run(&normal, false);
            let summary = parse_log(&log).1;
            assert_eq!((summary.errors, summary.warnings), (0, 0), "{log}");
            assert!(has_line(&log, &format!("START={cc}|120|SYNTAXCHECK")), "{log}");
            assert!(!has_line(&log, marker) && has_line(&log, &format!("CHECKED={marker}")), "{log}");
            let bytes = std::fs::read(&path).unwrap();
            let disk = String::from_utf8_lossy(&bytes);
            assert!(has_line(&disk, marker) && !disk.contains("DEBUG_ONLY"), "{disk}");
            if cc == 4 { assert!(!disk.contains("NORMAL_FIRST"), "{disk}"); }
        }
        // 用户显式设置的 OBS=0 不是 SAS 自动进入的语法检查状态。
        run("options obs=0; %let syscc=7;", true);
        let log = run("%put USER=&syscc|%sysfunc(getoption(obs));", false);
        assert!(has_line(&log, "USER=7|0"), "{log}");
        engine.shutdown();
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区和 64 位 SAS IOM Provider"]
    fn iom_preview_reads_formatted_work_tables() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        match next() {
            EngineEvent::WorkspaceReady { .. } => {}
            event => panic!("{event:?}"),
        }
        engine.submit(r#"
            options missing=' ' validvarname=upcase;
            proc format;
                value status 1='Yes' .='Unknown';
                value $group 'A'='甲组';
            run;
            data work.preview;
                length note $80;
                do seq=1 to 1025;
                    day='03mar2023'd; amount=1234.5; flag=1; arm='A';
                    note='中文,"abc"'||'0D0A'x||'end';
                    if seq=2 then call missing(day,amount,flag,note);
                    output;
                end;
                format seq z5. day yymmdd10. amount comma12.2 flag status. arm $group.;
            run;
            data work.blank; set work.preview(obs=0); run;
            data work.wide;
                array v[80] v1-v80;
                format v1-v80 z6.;
                do seq=1 to 2710;
                    do idx=1 to dim(v);
                        v[idx]=seq*100+idx;
                    end;
                    output;
                end;
                drop idx;
            run;
        "#.into());
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut streamed_log = String::new();
        loop {
            match next() {
                EngineEvent::LogChunk(chunk) => streamed_log.push_str(&chunk),
                EngineEvent::RunFinished { datasets, log, .. } => {
                    streamed_log.push_str(&log);
                    assert!(datasets.is_ok(), "{streamed_log}");
                    break;
                }
                event => panic!("{event:?}"),
            }
        }
        let load = |name, limit| {
            engine.load_dataset("WORK", name, limit);
            match next() {
                EngineEvent::DatasetLoaded { result, .. } => result,
                event => panic!("{event:?}"),
            }
        };
        let data = load("PREVIEW", 1024).unwrap();
        assert_eq!(data.columns, ["NOTE", "SEQ", "DAY", "AMOUNT", "FLAG", "ARM"]);
        assert_eq!(data.rows.len(), 1024);
        assert_eq!(data.rows[0], ["中文,\"abc\"\r\nend", "00001", "2023-03-03", "1,234.50", "Yes", "甲组"]);
        assert_eq!(data.rows[1], ["", "00002", "", "", "Unknown", "甲组"]);
        assert_eq!(data.rows[1023][1], "01024");
        assert!(load("NOT_FOUND", 1).is_err());
        let empty = load("BLANK", 10).unwrap();
        assert_eq!(empty.columns, data.columns);
        assert!(empty.rows.is_empty());
        let all = load("PREVIEW", 50_000).unwrap();
        assert_eq!(all.rows.len(), 1025);
        assert_eq!(all.rows[1024][1], "01025");
        let wide = load("WIDE", 50_000).unwrap();
        assert_eq!((wide.rows.len(), wide.columns.len()), (2710, 81));
        for (i, row) in wide.rows.iter().enumerate() {
            assert_eq!(row[0], format!("{:06}", (i + 1) * 100 + 1));
            assert_eq!(row[79], format!("{:06}", (i + 1) * 100 + 80));
            assert_eq!(row[80], (i + 1).to_string());
        }
        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_streams_log_and_supports_cancel() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        // 多步 sleep 程序应在 RunFinished 之前持续产生多个 LogChunk。
        engine.submit(
            "data _null_; do i=1 to 3; putlog 'STREAM_TICK ' i; rc=sleep(0.4,1); end; run;".into(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut chunk_count = 0usize;
        let mut log = String::new();
        loop {
            match next() {
                EngineEvent::LogChunk(chunk) => {
                    chunk_count += 1;
                    log.push_str(&chunk);
                }
                EngineEvent::RunFinished { datasets, .. } => {
                    assert!(datasets.is_ok(), "{log}");
                    break;
                }
                event => panic!("{event:?}"),
            }
        }
        assert!(chunk_count >= 2, "期望流式分多次返回日志，实际 chunk_count={chunk_count}, log={log}");
        assert!(log.contains("STREAM_TICK 1") && log.contains("STREAM_TICK 3"), "{log}");

        // 长时间任务在收到 Cancel 后应迅速中断并结束。
        let cancel_start = std::time::Instant::now();
        engine.submit(
            "data _null_; do i=1 to 30; putlog 'CANCEL_TICK ' i; rc=sleep(0.5,1); end; run;".into(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut cancelled = false;
        loop {
            match next() {
                EngineEvent::LogChunk(_) => {
                    if !cancelled {
                        engine.cancel();
                        cancelled = true;
                    }
                }
                EngineEvent::RunCancelled { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert!(cancelled);
        assert!(
            cancel_start.elapsed() < std::time::Duration::from_secs(3),
            "取消耗时过长: {:?}",
            cancel_start.elapsed()
        );

        // 连续 10 次复用同一连接点订阅提交（含全局语句、错误步与流式步），不应卡住或丢失完成信号。
        let cases = [
            "%let stress_x = 1;",
            "data _null_; putlog 'STRESS_1'; run;",
            "data bad_ds; set work.no_such_table_xyz; run;",
            "data _null_; do i=1 to 2; putlog 'STRESS_SLEEP ' i; rc=sleep(0.15,1); end; run;",
            "/* comment only */",
            "data _null_; putlog 'STRESS_2'; run;",
            "data bad_syntax; set ;;; run;",
            "%put STRESS_MACRO=&stress_x;",
            "data _null_; putlog 'STRESS_3'; run;",
            "proc means data=sashelp.class n; var age; run;",
        ];
        for (idx, code) in cases.iter().enumerate() {
            engine.submit((*code).to_string());
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }), "case {idx}");
            let mut finished = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                match events.recv_blocking() {
                    Ok(EngineEvent::LogChunk(_)) => {}
                    Ok(EngineEvent::RunFinished { .. }) => {
                        finished = true;
                        break;
                    }
                    Ok(event) => panic!("case {idx}: unexpected {event:?}"),
                    Err(e) => panic!("case {idx}: channel error {e}"),
                }
            }
            assert!(finished, "case {idx} ({code}) 未收到 RunFinished");
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_output_files_deduplicates_ods_events_and_parses_log_fallbacks() {
        use super::{com::OdsFileEvent, extract_output_files};

        let ods = vec![
            OdsFileEvent {
                dest: "RTF".into(),
                sub_type: String::new(),
                path: r"C:\Reports\Table1.rtf".into(),
            },
            OdsFileEvent {
                dest: "RTF".into(),
                sub_type: String::new(),
                path: r"c:\reports\table1.rtf".into(),
            },
            OdsFileEvent {
                dest: "PRINTER".into(),
                sub_type: "PDF".into(),
                path: r"C:\Reports\Summary 1.pdf".into(),
            },
        ];
        let log = concat!(
            "NOTE: 正在写入 RTF Body（主体）文件: \r\n",
            "      C:\\Reports\\Table1.rtf\r\n",
            "NOTE: ODS PDF 打印了 1 页，\r\n",
            "      位置: \r\n",
            "      C:\\Reports\\very_long_folder_name_\r\n",
            "      continued\\report.pdf。\r\n",
            "NOTE: \"C:\\Exports\\out.csv\" file was successfully created.\r\n",
            "NOTE: 列出写入 C:\\Plots\\fig1.png 的图像输出。\r\n",
        );
        let files = extract_output_files(&ods, log);
        assert_eq!(files.len(), 5);
        assert_eq!((files[0].kind.as_str(), files[0].file_name()), ("RTF", "Table1.rtf"));
        assert_eq!((files[1].kind.as_str(), files[1].file_name()), ("PDF", "Summary 1.pdf"));
        assert_eq!(
            (files[2].kind.as_str(), files[2].path.as_str()),
            ("PDF", r"C:\Reports\very_long_folder_name_continued\report.pdf")
        );
        assert_eq!((files[3].kind.as_str(), files[3].file_name()), ("CSV", "out.csv"));
        assert_eq!((files[4].kind.as_str(), files[4].file_name()), ("PNG", "fig1.png"));
    }

    #[test]
    fn extract_output_files_stops_at_stmt_lines_and_captures_data_step_rtf_only() {
        use super::{OutputFileInfo, extract_output_files, remap_staged_outputs};

        let log = concat!(
            "NOTE: Writing RTF Body file: C:\\out\\t1.rtf\r\n",
            "   9  proc report data=final;\r\n",
            "  MPRINT(TFL): run;\r\n",
            "NOTE: FILE 'C:\\out\\a.rtf' 是:\r\n",
            "      文件名=C:\\out\\a.rtf,\r\n",
            "      RECFM=V,LRECL=32767\r\n",
            "NOTE: The file RF is:\r\n",
            "      Filename=C:\\out\\b.rtf,\r\n",
            "      RECFM=V\r\n",
            "NOTE: FILE 'C:\\out\\debug.txt' 是:\r\n",
            "      文件名=C:\\out\\debug.txt,\r\n",
            "NOTE: The infile 'C:\\out\\in.rtf' is:\r\n",
            "      Filename=C:\\out\\in.rtf,\r\n",
            "NOTE: Infile 'C:\\out\\in2.rtf' 是:\r\n",
            "      文件名=C:\\out\\in2.rtf,\r\n",
        );
        let files = extract_output_files(&[], log);
        assert_eq!(
            files
                .iter()
                .map(|f| (f.kind.as_str(), f.path.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("RTF", r"C:\out\t1.rtf"),
                ("RTF", r"C:\out\a.rtf"),
                ("RTF", r"C:\out\b.rtf"),
            ]
        );

        let initial = vec![
            OutputFileInfo {
                path: r"C:/work/_saside_out_1.rtf".into(),
                kind: "RTF".into(),
            },
            OutputFileInfo {
                path: r"C:\share\final\t1.rtf".into(),
                kind: "RTF".into(),
            },
        ];
        let mappings = vec![(
            r"C:\work\_saside_out_1.rtf".to_string(),
            r"C:/share/final/t1.rtf".to_string(),
        )];
        let (remapped, fast_map) = remap_staged_outputs(initial, &mappings);
        assert_eq!(remapped.len(), 1, "{remapped:?}");
        assert_eq!(remapped[0].path, r"C:/share/final/t1.rtf");
        assert_eq!(
            fast_map.get(r"c:\share\final\t1.rtf").map(String::as_str),
            Some(r"C:\work\_saside_out_1.rtf")
        );
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_ods_rtf_under_nonotes_printto_and_fileref() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let rtf_nonotes = dir.path().join("nonotes.rtf");
        let rtf_printto = dir.path().join("printto.rtf");
        let log_printto = dir.path().join("printto.log");
        let rtf_fileref = dir.path().join("fileref.rtf");
        let rtf_tagsets = dir.path().join("tagsets.rtf");

        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let run_case = |code: String| {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            let mut found = Vec::new();
            let mut rtf_checks = Vec::new();
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::ProcCompareDetected(_) => {}
                    EngineEvent::OutputFiles(files) => found = files,
                    EngineEvent::RtfPageChecks(checks) => rtf_checks = checks,
                    EngineEvent::RunFinished { .. } => break,
                    event => panic!("{event:?}"),
                }
            }
            (found, rtf_checks)
        };

        let (found, checks) = run_case(format!(
            "options nonotes; ods results off; ods rtf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods rtf close; ods results on; options notes;",
            rtf_nonotes.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("nonotes.rtf")),
            "nonotes: {found:?}"
        );
        assert_eq!(checks.len(), 1, "nonotes checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "nonotes check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "proc printto log='{}' new; run; \
             ods rtf file='{}'; proc print data=sashelp.class(obs=2); run; ods rtf close; \
             proc printto; run;",
            log_printto.display(),
            rtf_printto.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("printto.rtf")),
            "printto: {found:?}"
        );
        assert_eq!(checks.len(), 1, "printto checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "printto check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "filename rf '{}'; ods rtf file=rf; \
             proc print data=sashelp.class(obs=2); run; \
             ods rtf close; filename rf clear;",
            rtf_fileref.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF"
                && f.file_name().eq_ignore_ascii_case("fileref.rtf")
                && !f.path.eq_ignore_ascii_case("RF")),
            "fileref: {found:?}"
        );
        assert_eq!(checks.len(), 1, "fileref checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "fileref check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "ods tagsets.rtf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods tagsets.rtf close;",
            rtf_tagsets.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("tagsets.rtf")),
            "tagsets: {found:?}"
        );
        assert_eq!(checks.len(), 1, "tagsets checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "tagsets check result: {checks:?}");

        let (found, checks) = run_case("proc print data=sashelp.class(obs=2); run;".to_string());
        assert!(found.is_empty(), "plain proc print should not emit output files: {found:?}");
        assert!(checks.is_empty(), "plain proc print should not emit rtf checks: {checks:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_ods_rtf_and_pdf_outputs_and_fetches_binary() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let rtf = dir.path().join("t1.rtf");
        let pdf = dir.path().join("r1.pdf");
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let code = format!(
            "ods rtf file='{}'; ods pdf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods _all_ close;",
            rtf.display(),
            pdf.display()
        );
        engine.submit(code);
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut found = Vec::new();
        let mut rtf_checks = Vec::new();
        loop {
            match next() {
                EngineEvent::LogChunk(_) => {}
                EngineEvent::OutputFiles(files) => found = files,
                EngineEvent::RtfPageChecks(checks) => rtf_checks = checks,
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert!(found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("t1.rtf")), "{found:?}");
        assert!(found.iter().any(|f| f.kind == "PDF" && f.file_name().eq_ignore_ascii_case("r1.pdf")), "{found:?}");
        assert_eq!(rtf_checks.len(), 1, "{rtf_checks:?}");
        assert_eq!(rtf_checks[0].result, Ok(crate::rtf::RtfPageCount { actual: 1, planned: 1 }));

        // 通过 IFileService 远程读取刚生成的 RTF 文件并校验 RTF 文件头。
        let rtf_path = found.iter().find(|f| f.kind == "RTF").unwrap().path.clone();
        engine.fetch_output_file(&rtf_path).unwrap();
        match next() {
            EngineEvent::OutputFileFetched { path, result } => {
                assert_eq!(path, rtf_path);
                let local = result.unwrap();
                let bytes = std::fs::read(&local).unwrap();
                assert!(bytes.starts_with(br"{\rtf"), "unexpected header: {:?}", &bytes[..bytes.len().min(16)]);
                let _ = std::fs::remove_dir_all(local.parent().unwrap());
            }
            event => panic!("{event:?}"),
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_output_dataset_targets_handles_mem_events_and_log_notes() {
        use super::{
            com::{DataMemberEvent, DataMemberEventKind},
            extract_output_dataset_targets,
        };

        let ev = |kind, lib: &str, member: &str| DataMemberEvent {
            kind,
            lib: lib.to_string(),
            member: member.to_string(),
        };

        // Create / Replace / Delete / re-Create / Rename + 忽略非 DATA 成员 + 去重保序
        let events = vec![
            ev(DataMemberEventKind::Create, "WORK    ", "out1.DATA    "),
            ev(DataMemberEventKind::Create, "WORK", "formats.CATALOG"),
            ev(DataMemberEventKind::Create, "WORK", "v1.VIEW"),
            ev(DataMemberEventKind::Create, "WORK", "s1.ITEMSTOR"),
            ev(DataMemberEventKind::Create, "WORK", "temp_del.DATA"),
            ev(DataMemberEventKind::Replace, "work", "OUT1.data"),
            ev(DataMemberEventKind::Create, "MYOUT", "out2.DATA"),
            ev(DataMemberEventKind::Delete, "WORK", "temp_del.DATA"),
            ev(DataMemberEventKind::Create, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Delete, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Create, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Rename, "MYOUT", "renamed_ds.DATA"),
        ];
        // has_mem_sub = true 时：只补充原位修改/追加/重命名，不从创建 NOTE 误加或加回被删除表。
        let log = concat!(
            "NOTE: There were 19 observations read from the data set SASHELP.CLASS.\r\n",
            "注意: 已从数据集 MYOUT.EXISTING 读取了 5 个观测。\r\n",
            "NOTE: The data set WORK.ONLY_FROM_NOTE has 3 observations and 2 variables.\r\n",
            "NOTE: 2 rows were inserted into MYOUT.APPENDED.\r\n",
            "NOTE: 1 行已插入至 WORK.TEMP_DEL 中。\r\n",
            "NOTE: 正在向 MYOUT.ZH_APP 追加 WORK.OUT1。\r\n",
            "NOTE: Appending WORK.OUT1 to MYOUT.EN_APP.\r\n",
        );
        let targets = extract_output_dataset_targets(&events, true, log);
        assert_eq!(
            targets,
            vec![
                ("WORK".into(), "OUT1".into()),
                ("MYOUT".into(), "OUT2".into()),
                ("WORK".into(), "REBORN".into()),
                ("MYOUT".into(), "RENAMED_DS".into()),
                ("MYOUT".into(), "APPENDED".into()),
                ("MYOUT".into(), "ZH_APP".into()),
                ("MYOUT".into(), "EN_APP".into()),
            ]
        );

        // has_mem_sub = false 时：使用中英文 NOTE 兜底，且绝不匹配只读 NOTE。
        let fallback_log = concat!(
            "NOTE: There were 19 observations read from the data set SASHELP.CLASS.\r\n",
            "注意：已从数据集 RAW.DM 读取了 10 个观测。\r\n",
            "NOTE: The data set WORK.EN_DS has\r\n",
            "      19 observations and 5 variables.\r\n",
            "NOTE: Table MYLIB.EN_SQL created, with 4 rows and 2 columns.\r\n",
            "注意: 数据集 WORK.ZH_DS 有 12 个观测和 3 个变量。\r\n",
            "注意：表 MYLIB.ZH_SQL 创建完成，包含 8 行，4 列。\r\n",
            "NOTE: Changing the name WORK.OLD_EN to WORK.NEW_EN.\r\n",
            "注意：已将 WORK.OLD_ZH 的名称更改为 WORK.NEW_ZH。\r\n",
        );
        let fallback = extract_output_dataset_targets(&[], false, fallback_log);
        assert_eq!(
            fallback,
            vec![
                ("WORK".into(), "EN_DS".into()),
                ("MYLIB".into(), "EN_SQL".into()),
                ("WORK".into(), "ZH_DS".into()),
                ("MYLIB".into(), "ZH_SQL".into()),
                ("WORK".into(), "NEW_EN".into()),
                ("WORK".into(), "NEW_ZH".into()),
            ]
        );
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_reports_only_output_datasets_not_reads_or_existing() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let run = |code: String| -> Vec<super::DatasetInfo> {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) => {}
                    EngineEvent::RunFinished { datasets, log, .. } => {
                        return datasets.unwrap_or_else(|e| panic!("{e}\n{log}"));
                    }
                    event => panic!("{event:?}"),
                }
            }
        };

        // 第 1 次运行：创建临时库和已有数据集 myout.existing。
        let setup_out = run(format!(
            "libname myout '{}'; data myout.existing; set sashelp.class(obs=3); run;",
            dir.path().display()
        ));
        let setup_names: Vec<_> = setup_out.iter().map(|d| format!("{}.{}", d.lib, d.name)).collect();
        assert_eq!(setup_names, vec!["MYOUT.EXISTING"]);

        // 第 2 次运行：在 nonotes 下读取 sashelp.class 与 myout.existing，新建 out1/out2，并删除临时表 temp_del。
        let run2_out = run(
            "options nonotes;\n\
             data work.out1; set sashelp.class(obs=5); run;\n\
             data myout.out2(label='Output table'); set myout.existing; x=1; run;\n\
             data work.temp_del; a=1; run;\n\
             proc datasets lib=work nolist; delete temp_del; quit;\n\
             options notes;"
                .to_string(),
        );
        let run2_names: Vec<_> = run2_out.iter().map(|d| format!("{}.{}", d.lib, d.name)).collect();
        assert_eq!(run2_names, vec!["WORK.OUT1", "MYOUT.OUT2"]);
        assert!(run2_out.iter().all(|d| d.updated));
        assert_eq!((run2_out[0].nobs, run2_out[0].nvar), (5, 5));
        assert_eq!((run2_out[1].nobs, run2_out[1].nvar), (3, 6));
        assert_eq!(run2_out[1].label, "Output table");

        // 第 3 次运行：只读操作不应返回任何输出数据集。
        let run3_out = run("proc print data=sashelp.class(obs=2); run;".to_string());
        assert!(run3_out.is_empty(), "只读运行不应列出数据集: {run3_out:?}");

        // 空表仍有列；观测数不受预览行数上限影响。
        let outputs = run(
            "data work.empty; length a b 8; stop; run;\n\
             data work.large; do i=1 to 50001; output; end; run;".into(),
        );
        let sizes: Vec<_> = outputs.iter().map(|d| (d.name.as_str(), d.nobs, d.nvar)).collect();
        assert_eq!(sizes, [("EMPTY", 0, 2), ("LARGE", 50001, 1)]);

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_checks_rtf_real_and_planned_pages() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let matched = dir.path().join("matched.rtf");
        let overflow = dir.path().join("overflow.rtf");
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let run_checks = |code: String| -> Vec<super::RtfPageCheck> {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            let mut checks = Vec::new();
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) => {}
                    EngineEvent::RtfPageChecks(c) => checks = c,
                    EngineEvent::RunFinished { .. } => return checks,
                    event => panic!("{event:?}"),
                }
            }
        };

        // 2 个 proc 生成 2 个分节符，每页仅 3 行：计划 2 页，真实 2 页。
        let c1 = run_checks(format!(
            "ods rtf file='{}'; \
             proc print data=sashelp.class(obs=3); run; \
             proc print data=sashelp.class(obs=3); run; \
             ods rtf close;",
            matched.display()
        ));
        assert_eq!(c1.len(), 1, "{c1:?}");
        assert_eq!(c1[0].result, Ok(crate::rtf::RtfPageCount { actual: 2, planned: 2 }));

        // 单个分节内输出大量行导致自动跨页：计划 1 页，真实 > 1 页。
        let c2 = run_checks(format!(
            "data work.big_rtf; do i=1 to 120; x=i; y='overflow test line'; output; end; run; \
             ods rtf file='{}'; \
             proc print data=work.big_rtf; run; \
             ods rtf close;",
            overflow.display()
        ));
        assert_eq!(c2.len(), 1, "{c2:?}");
        let count = c2[0].result.as_ref().unwrap();
        assert_eq!(count.planned, 1, "{c2:?}");
        assert!(count.actual > 1, "expected overflow actual > 1, got {count:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_proc_compare_requests_handles_listing_log_and_macros() {
        use super::extract_proc_compare_requests;

        let zh_list = "比较 WORK.T_BASE 与 MYLIB.T_COMP\n(METHOD=EXACT)";
        let code = "/* proc compare base=x comp=y; run; */\n\
                    proc compare base=work.t_base compare=mylib.t_comp criterion=0.001;\n\
                      id usubjid visit;\n\
                    run;";
        let reqs = extract_proc_compare_requests(code, "", zh_list);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].base_label(), "WORK.T_BASE");
        assert_eq!(reqs[0].comp_label(), "MYLIB.T_COMP");
        assert_eq!(reqs[0].keys, vec!["USUBJID", "VISIT"]);
        assert!((reqs[0].tolerance - 0.001).abs() < 1e-12);

        // 宏调用场景：代码无字面量，仅 listing 输出英文 Comparison of ... with ...
        let en_list = "Comparison of PROD.ADSL with QC.ADSL\n";
        let reqs_en = extract_proc_compare_requests("%my_cmp(adsl);", "", en_list);
        assert_eq!(reqs_en.len(), 1);
        assert_eq!(reqs_en[0].base_label(), "PROD.ADSL");
        assert_eq!(reqs_en[0].comp_label(), "QC.ADSL");

        // noprint 场景：从日志读取记录兜底
        let log_np = "NOTE: 从数据集 WORK.A. 读取了 3 个观测\n\
                      NOTE: 从数据集 WORK.B. 读取了 3 个观测\n\
                      NOTE: “PROCEDURE COMPARE”所用时间: 0.01 秒";
        let reqs_np = extract_proc_compare_requests("proc compare base=a comp=b noprint; id id; run;", log_np, "");
        assert_eq!(reqs_np.len(), 1);
        assert_eq!(reqs_np[0].base_label(), "WORK.A");
        assert_eq!(reqs_np[0].comp_label(), "WORK.B");
        assert_eq!(reqs_np[0].keys, vec!["ID"]);
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_proc_compare_and_loads_diff_datasets() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        engine.submit(
            "data work.cmp_b; length id $8 txt $10; format dt date9.; \
             id='001'; x=1.25; dt='01JAN2026'd; txt='Hello'; output; \
             id='002'; x=.; dt=.; txt='World'; output; run;\n\
             data work.cmp_c; length id $8 txt $10; format dt date9.; \
             id='001'; x=1.26; dt='01JAN2026'd; txt='Hello!'; output; \
             id='002'; x=.; dt=.; txt='World'; output; run;\n\
             proc compare base=work.cmp_b compare=work.cmp_c; id id; run;"
                .to_string(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut detected = Vec::new();
        loop {
            match next() {
                EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) | EngineEvent::RtfPageChecks(_) => {}
                EngineEvent::ProcCompareDetected(reqs) => detected = reqs,
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].base_label(), "WORK.CMP_B");
        assert_eq!(detected[0].comp_label(), "WORK.CMP_C");
        assert_eq!(detected[0].keys, vec!["ID"]);

        engine.load_diff(7, detected[0].clone(), 1000);
        match next() {
            EngineEvent::DiffLoaded { seq, result, .. } => {
                assert_eq!(seq, 7);
                let (left, right) = result.unwrap();
                let diff = crate::diff::engine::DiffData::build_configured(
                    left,
                    right,
                    detected[0].tolerance,
                    Default::default(),
                    detected[0].keys.clone(),
                );
                assert_eq!(diff.changed_rows, 1);
                assert_eq!(diff.changed_cells, 2);
                assert!(diff.columns.iter().any(|c| c.name.eq_ignore_ascii_case("dt")));
            }
            event => panic!("{event:?}"),
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区和 64 位 SAS IOM Provider"]
    fn iom_full_diff_reads_two_cursors_past_quick_limit() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle, FullOptions};
        use std::sync::Arc;

        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));
        assert!(engine.submit(
            "data work.qcleft work.qcright; length txt $8; format dt date9.; \
             do id=1 to 50001; x=.; txt=' '; dt='01JAN2026'd; output work.qcleft; \
             if id=50001 then do; x=1.25; txt='last'; end; output work.qcright; end; run;".into(),
        ));
        loop {
            match next() {
                EngineEvent::RunStarted { .. } | EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_) => {}
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        let job = Arc::new(());
        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(), base_name: "QCLEFT".into(),
            comp_lib: "WORK".into(), comp_name: "QCRIGHT".into(),
            keys: vec!["ID".into()], tolerance: 0.,
        };
        assert!(engine.full_diff(8, req, FullOptions {
            hidden: Default::default(), active: Arc::downgrade(&job),
        }));
        let report = loop {
            match next() {
                EngineEvent::FullDiffProgress { seq: 8, .. } => {}
                EngineEvent::FullDiffLoaded { seq: 8, result } => break result.unwrap(),
                event => panic!("{event:?}"),
            }
        };
        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
        assert!(report.summary().contains("左表行数: 50001\n右表行数: 50001"));
        assert_eq!(report.page_count(), 1);
        let lines = report.page(0).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|s| s.contains("左行 50001 | 右行 50001")));
        assert!(lines.iter().any(|s| s.ends_with("左值 . | 右值 1.25")), "{lines:?}");
        assert!(lines.iter().any(|s| s.contains("右值 \"last")), "{lines:?}");
    }

    #[test]
    fn iom_reads_chunked_libraries_without_echoes_or_duplicate_paths() {
        let mut chunks = [
            "1  if _n_=1 then putlog '@SI:BEGIN';\r\n2  putlog '@SI:L|' libname;\r\n  @SI:BE",
            "GIN\r\n @SI:L|work   \r\n@SI:L| RAW",
            "DATA1\r\n@SI:L|SASHELP\r\n@SI:L|rawdata1\r",
            "\n注意：已从 SASHELP.VLIBNAM 读取 4 个观测。\n3  putlog '@SI:END';\n@SI:END\n",
            "NOTE: DATA statement used.\r\n",
            "",
        ].into_iter();
        let log = read_metadata_log(|| Ok(chunks.next().unwrap().into())).unwrap();
        let libs = parse_libraries(&log).unwrap();
        let names: Vec<_> = libs.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["RAWDATA1", "SASHELP", "WORK"]);
        assert_eq!(chunks.len(), 0);
    }

    fn library_record(name: &str, engine: &str, level: usize, path: &str) -> String {
        let chars = path.chars().collect::<Vec<_>>();
        let mut row = format!("@SI:L|{name}\r\n@SI:H|{engine} | {level} | {}\r\n", chars.len());
        for part in chars.chunks(10) {
            row.push_str(&format!("@SI:P|{:<40}|\r\n", part.iter().collect::<String>()));
        }
        row
    }

    mod access_coordination {
        use super::super::{AccessPlan, Claims, EngineEvent, EngineHandle, LibraryMap, SessionAccess,
            SubmitExit, reconnect_workspace_with, submit_error};
        use std::sync::{Arc, Barrier, atomic::AtomicU64};

        fn libraries() -> LibraryMap {
            let mut rows = String::from("@SI:BEGIN\n");
            for (name, dir) in [("RAW", "D:/private/data"), ("ALIAS", r"d:\PRIVATE\DATA"),
                ("QC", "/qc"), ("WORK", "/work/1")] {
                rows.push_str(&super::library_record(name, "V9", 0, dir));
            }
            let mut map = LibraryMap::default();
            map.refresh(Ok(rows + "@SI:END")).unwrap();
            map
        }

        fn write(map: &LibraryMap, lib: &str, name: &str) -> AccessPlan {
            let mut plan = AccessPlan::default();
            map.add(&mut plan, lib, name, true);
            plan
        }

        #[test]
        fn concurrent_readers_share_aliases_and_writers_take_all_or_nothing() {
            let map = libraries();
            let claims = Claims::default();
            let session = SessionAccess::new(claims.clone());
            // 同步起跑，所有线程都完成申请前不可释放；不依赖调度先后或计时断言。
            for writing in [false, true] {
                let gate = Arc::new(Barrier::new(8));
                let winners = std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for i in 0..8 {
                        let gate = gate.clone();
                        let worker = SessionAccess::new(claims.clone());
                        let lib = if i % 2 == 0 { "Raw" } else { "ALIAS" };
                        let mut plan = map.read(lib, "dm");
                        if writing { map.add(&mut plan, lib, "DM", true); }
                        assert_eq!(plan.tables.len(), 1);
                        handles.push(scope.spawn(move || {
                            gate.wait();
                            let lease = worker.acquire(plan);
                            gate.wait();
                            lease.is_ok()
                        }));
                    }
                    handles.into_iter().map(|h| usize::from(h.join().unwrap())).sum::<usize>()
                });
                assert_eq!(winners, if writing { 1 } else { 8 });
                assert!(claims.lock().unwrap().is_empty());
            }
            let reader = session.acquire(map.read("RAW", "DM")).unwrap();
            let (plan, _) = map.submission("data alias.dm qc.a;set raw.dm;run;");
            assert_eq!(plan.tables.len(), 2);
            assert!(session.acquire(plan).is_err());
            assert_eq!(claims.lock().unwrap().len(), 1);
            assert!(session.acquire(write(&map, "QC", "A")).is_ok());
            drop(reader);
            assert!(session.acquire(AccessPlan::exclusive()).is_ok());
        }

        #[test]
        fn programs_are_serial_even_for_known_disjoint_inputs() {
            let map = libraries();
            let session = SessionAccess::new(Claims::default());
            let _running = session.acquire(map.submission("proc print data=raw.dm;run;").0).unwrap();
            assert!(session.acquire(map.submission("proc print data=qc.a;run;").0).is_err());
            assert!(session.acquire(map.read("ALIAS", "dm")).is_ok());
            assert!(session.acquire(write(&map, "ALIAS", "dm")).is_err());
            assert!(session.acquire(write(&map, "QC", "DM")).is_ok());
        }

        #[test]
        fn unknown_reads_cover_every_writer_and_unknown_writes_exclude_readers() {
            let map = libraries();
            let read = map.read("RAW", "A");
            let writer = write(&map, "QC", "B");
            for unknown in [map.read("SQL", "DM"), map.read("RAW", "中文"),
                map.submission("proc print data=unknown.dm;run;").0] {
                assert!(unknown.read_all && !unknown.exclusive);
                assert!(!unknown.conflicts(&read) && !read.conflicts(&unknown));
                assert!(unknown.conflicts(&writer) && writer.conflicts(&unknown));
            }
            for unknown in [write(&map, "MULTI", "DM"), map.submission("data new.dm;run;").0,
                map.submission("data work.dm;set raw.&table;run;").0,
                map.submission("libname raw clear; data work.a;run;").0] {
                assert!(unknown.exclusive && unknown.conflicts(&read) && read.conflicts(&unknown));
            }
        }

        #[test]
        fn both_qc_inputs_are_reserved_before_read_and_freed_on_error() {
            let map = libraries();
            let claims = Claims::default();
            let qc = SessionAccess::new(claims.clone());
            let other = SessionAccess::new(claims.clone());
            let mut req = crate::diff::CompareRequest {
                base_lib: "RAW".into(), base_name: "DM".into(), comp_lib: "QC".into(),
                comp_name: "DM".into(), keys: vec![], tolerance: 0.0,
            };
            let right = other.acquire(write(&map, "QC", "DM")).unwrap();
            assert!(qc.with_access::<()>(map.comparison(&req), || panic!("started reading left")).is_err());
            assert!(other.acquire(write(&map, "ALIAS", "DM")).is_ok());
            drop(right);
            let result = qc.with_access::<()>(map.comparison(&req), || {
                assert!(claims.try_lock().is_ok());
                assert!(other.acquire(map.read("RAW", "DM")).is_ok());
                for lib in ["ALIAS", "QC"] { assert!(other.acquire(write(&map, lib, "DM")).is_err()); }
                Err("cancelled".into())
            });
            assert_eq!(result.unwrap_err(), "cancelled");
            assert!(claims.lock().unwrap().is_empty());
            req.comp_lib = "ALIAS".into();
            assert_eq!(map.comparison(&req).tables.len(), 1);
            req.base_lib = "DBMS".into();
            assert!(map.comparison(&req).read_all);
        }

        #[test]
        fn paging_accounts_for_scratch_table_and_filter_side_effects() {
            let map = libraries();
            let browse = map.browse("ALIAS", "dm", None, false);
            let page = map.browse("RAW", "dm", Some(" "), true);
            assert!(!page.conflicts(&browse));
            assert!(page.conflicts(&map.read("WORK", "_si_pg_tmp")));
            assert!(page.conflicts(&write(&map, "ALIAS", "DM")));
            assert!(page.conflicts(&page));
            let mut other = libraries();
            other.directories.insert("WORK".into(), Arc::from("/work/2"));
            assert!(!page.conflicts(&other.browse("RAW", "DM", None, true)));
            other.directories.remove("WORK");
            assert!(other.browse("RAW", "DM", None, true).exclusive);
            for paged in [false, true] {
                assert!(map.browse("RAW", "DM", Some("x=%dynamic"), paged).conflicts(&browse));
            }
        }

        #[test]
        fn rejected_or_stale_submit_never_starts_and_cancel_alone_does_not_release() {
            let map = libraries();
            let mut owner = SessionAccess::new(Claims::default());
            let other = SessionAccess::new(owner.claims.clone());
            let (engine, _commands, events) = EngineHandle::channels();
            let code = "data raw.dm;run;";
            let read = other.acquire(map.read("ALIAS", "DM")).unwrap();
            assert_eq!(owner.begin_submit(&map, code, 0, &engine.run_epoch, &events), None);
            assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunFailed(e))
                if e.starts_with("未提交 SAS 程序：数据集访问冲突") && !e.contains("private")));
            assert!(owner.running.is_none());
            drop(read);
            assert_eq!(owner.begin_submit(&map, code, 0, &engine.run_epoch, &events), Some(false));
            engine.cancel();
            assert!(other.acquire(map.read("ALIAS", "DM")).is_err());
            owner.finish_submit(&SubmitExit::Done, false);
            assert!(other.acquire(map.read("ALIAS", "DM")).is_ok());
            assert_eq!(owner.begin_submit(&map, code, 0, &engine.run_epoch, &events), None);
            assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunSkipped)));
            assert!(engine.events.try_recv().is_err());
            assert!(owner.claims.lock().unwrap().is_empty());
        }

        #[test]
        fn submit_exception_requires_completion_and_usable_original_session() {
            let (tx, rx) = async_channel::unbounded();
            let unconfirmed = submit_error("lost reply".into(), false, || panic!("no probe"), &tx);
            assert!(matches!(unconfirmed, SubmitExit::Lost(_)));
            let broken = submit_error("failed".into(), true, || Err("mode unknown".into()), &tx);
            assert!(matches!(broken, SubmitExit::Lost(_)));
            assert!(rx.try_recv().is_err());
            let confirmed = submit_error("failed".into(), true, || Ok(()), &tx);
            assert!(matches!(confirmed, SubmitExit::Done));
            assert!(matches!(rx.try_recv(), Ok(EngineEvent::RunFailed(e)) if e == "failed"));
            assert!(rx.try_recv().is_err());
        }

        #[test]
        fn manual_claim_survives_until_close_only_if_actually_submitted() {
            let map = libraries();
            let mut owner = SessionAccess::new(Claims::default());
            let other = SessionAccess::new(owner.claims.clone());
            let (tx, _) = async_channel::unbounded();
            let epoch = AtomicU64::default();
            for code in ["lock raw.dm;", "sasfile raw.dm load;"] {
                assert_eq!(owner.begin_submit(&map, code, 0, &epoch, &tx), Some(true));
                owner.finish_submit(&SubmitExit::Skipped, true);
                assert!(other.acquire(AccessPlan::exclusive()).is_ok());
                assert_eq!(owner.begin_submit(&map, code, 0, &epoch, &tx), Some(true));
                owner.finish_submit(&SubmitExit::Done, true);
                assert!(matches!(other.acquire(map.read("QC", "A")), Err(e) if e.contains("LOCK")));
                assert_eq!(owner.begin_submit(&map, "lock raw.dm clear;", 0, &epoch, &tx), Some(true));
                owner.finish_submit(&SubmitExit::Done, true);
                assert_eq!(owner.claims.lock().unwrap().len(), 1);
                owner.close_confirmed();
                assert!(other.acquire(AccessPlan::exclusive()).is_ok());
            }
        }

        #[test]
        fn disconnect_and_shutdown_wait_for_close_and_reconnect_cannot_bypass_quarantine() {
            let map = libraries();
            let (tx, _) = async_channel::unbounded();
            for closed in [true, false] {
                for exit in [SubmitExit::Shutdown, SubmitExit::Lost("timeout".into())] {
                    let claims = Claims::default();
                    let mut old = SessionAccess::new(claims.clone());
                    assert_eq!(old.begin_submit(&map, "data raw.dm;run;", 0, &AtomicU64::default(), &tx), Some(false));
                    old.finish_submit(&exit, false);
                    let mut ws = Some(old);
                    let (_, _, ok) = reconnect_workspace_with(&mut ws, |mut old| {
                        assert!(SessionAccess::new(claims.clone()).acquire(map.read("ALIAS", "dm")).is_err());
                        if closed { old.close_confirmed(); }
                    }, || Ok(SessionAccess::new(claims.clone())), |_| Ok(Vec::new()), "mock");
                    assert!(ok);
                    let new = ws.unwrap();
                    let result = new.acquire(map.read("ALIAS", "dm"));
                    if closed { assert!(result.is_ok()); }
                    else { assert!(matches!(result, Err(e) if e.contains("关闭未确认"))); }
                    assert!(new.acquire(map.read("QC", "DM")).is_ok());
                }
            }
        }

        #[test]
        fn sasfile_failed_load_and_close_keep_original_claim_until_confirmed() {
            let map = libraries();
            let mut session = SessionAccess::new(Claims::default());
            let other = SessionAccess::new(session.claims.clone());
            let key = ("RAW".to_string(), "DM".to_string());
            let plan = || map.read("RAW", "DM");
            let success = |marker: &str| Ok(format!("  {marker}  \r\n"));
            for response in [Err("transport".into()), Ok(String::new()), Ok("ERROR: rejected\n@SI:PIN_DONE".into()),
                Ok("错误：未能执行\n@SI:PIN_DONE".into()), Ok("10 %put @SI:PIN_DONE;".into())] {
                assert!(session.update_pin(key.clone(), plan(), true, |_| response.clone()).is_err());
                assert!(session.update_pin(key.clone(), plan(), true, |_| panic!("duplicate load")).is_err());
                assert!(session.update_pin(key.clone(), plan(), false, |_| response).is_err());
                assert!(session.acquire(map.read("ALIAS", "DM")).is_ok());
                assert!(matches!(other.acquire(write(&map, "ALIAS", "DM")), Err(e) if e.contains("SASFILE")));
                assert!(session.acquire(AccessPlan::exclusive()).is_err());
                assert!(session.acquire(write(&map, "QC", "DM")).is_ok());
                session.update_pin(key.clone(), plan(), false, success).unwrap();
                assert!(other.acquire(AccessPlan::exclusive()).is_ok());
            }
        }

        #[test]
        fn sasfile_requires_current_ack_without_errors_or_echoes() {
            let map = libraries();
            let mut session = SessionAccess::new(Claims::default());
            let key = ("RAW".into(), "DM".into());
            let mut previous = String::new();
            session.update_pin(key.clone(), map.read("RAW", "DM"), true, |marker| {
                previous = marker.to_string();
                Ok(previous.clone())
            }).unwrap();
            for prefix in ["ERROR: /private/data", "错误：/private/data", "19 putlog '", "duplicate", "old"] {
                let err = session.update_pin(key.clone(), map.read("RAW", "DM"), false, |marker| {
                    assert_ne!(marker, previous);
                    Ok(match prefix {
                        "old" => previous.clone(),
                        "duplicate" => format!("{marker}\n{marker}"),
                        "19 putlog '" => format!("{prefix}{marker}';"),
                        _ => format!("{prefix}\n{marker}"),
                    })
                }).unwrap_err();
                assert!(!err.contains("private"));
                assert!(session.acquire(write(&map, "ALIAS", "DM")).is_err());
            }
            session.close_confirmed();
        }

        #[test]
        fn sasfile_unknown_targets_require_same_mapping_generation() {
            let mut map = libraries();
            let mut session = SessionAccess::new(Claims::default());
            let key = ("MULTI".into(), "DM".into());
            let ack = |marker: &str| Ok(marker.to_owned());
            for load in [true, false, true] {
                session.update_pin(key.clone(), map.read("MULTI", "DM"), load, ack).unwrap();
            }
            // 同名串联库前后都是 read_all，刷新后不再能证明还是同一资源。
            map.refresh(Ok("@SI:BEGIN\n@SI:L|MULTI\n@SI:END".into())).unwrap();
            assert!(session.update_pin(key, map.read("MULTI", "DM"), false, |_| panic!("stale close")).is_err());
            assert!(session.acquire(AccessPlan::exclusive()).is_err());
            session.close_confirmed();
            assert!(session.acquire(AccessPlan::exclusive()).is_ok());
        }

        #[test]
        fn sasfile_rebinding_never_releases_the_old_physical_table() {
            let mut map = libraries();
            let mut session = SessionAccess::new(Claims::default());
            let other = SessionAccess::new(session.claims.clone());
            let key = ("RAW".to_string(), "DM".to_string());
            session.update_pin(key.clone(), map.read("RAW", "DM"), true, |marker| {
                assert!(other.claims.try_lock().is_ok());
                assert!(other.acquire(write(&map, "ALIAS", "DM")).is_err());
                Ok(marker.into())
            }).unwrap();
            map.directories.insert("RAW".into(), Arc::from("/new"));
            assert!(session.update_pin(key.clone(), map.read("RAW", "DM"), false, |_| panic!("wrong directory")).is_err());
            assert!(other.acquire(write(&map, "RAW", "DM")).is_ok());
            map.directories.remove("RAW");
            assert!(session.update_pin(key, map.read("RAW", "DM"), false, |_| panic!("unknown directory")).is_err());
            drop(session);
            assert!(matches!(other.acquire(write(&map, "ALIAS", "DM")), Err(e) if e.contains("关闭未确认")));
        }
    }

    #[test]
    fn physical_library_aliases_use_server_paths_and_keep_names_private() {
        let mut input = "@SI:BEGIN\r\n11 putlog '@SI:P|' _si_part;\n".to_string();
        for (lib, path) in [("raw", r"D:\临床 试验\Data\"), ("raw", "d:/临床 试验/data"),
            ("copy", "D:/临床 试验//./DATA"), ("other", "D:/临床 试验/other"),
            ("NAS1", r"\\NAS\Trial\DM"), ("NAS2", "//nas/trial/dm/"),
            ("SRC", "/mnt/ab   c|中文"), ("DEST", "/mnt/ab   c|中文/"), ("UNIX", "/mnt/AB   c|中文/")] {
            input.push_str(&library_record(lib, "V9", 0, path));
        }
        input.push_str("@SI:END\n");
        let mut chunks = input.chars().collect::<Vec<_>>().chunks(7).map(|part| part.iter().collect::<String>()).collect::<Vec<_>>().into_iter();
        let mut map = super::LibraryMap::default();
        let libs = map.refresh(read_metadata_log(|| Ok(chunks.next().unwrap_or_default()))).unwrap();
        assert_eq!(libs.len(), 8);
        assert_eq!(libs.iter().find(|l| l.name == "RAW").unwrap().alias_group.as_deref(), Some("COPY"));
        assert!(!format!("{libs:?}").contains("临床"));
        let dirs = map.directories;
        assert_eq!(dirs["RAW"], dirs["COPY"]);
        assert_ne!(dirs["RAW"], dirs["OTHER"]);
        assert_eq!(dirs["NAS1"], dirs["NAS2"]);
        assert_eq!(dirs["DEST"], dirs["SRC"]);
        assert_eq!(&*dirs["SRC"], "/mnt/ab   c|中文");
        assert_ne!(dirs["SRC"], dirs["UNIX"]);
    }

    #[test]
    fn physical_library_unknown_and_partial_paths_never_become_independent() {
        let mut input = "@SI:BEGIN\n@SI:L|WORK\n".to_string();
        for (lib, engine, level, path) in [("SQL", "ODBC", 0, "/db"), ("FIRST", "V9", 1, "/dir"),
            ("MULTI", "BASE", 0, "/dir"), ("MULTI", "BASE", 0, "/two"), ("MULTI", "BASE", 0, "/dir"),
            ("MIX", "V9", 0, "/dir"), ("MIX", "OTHER", 0, "/dir"), ("EMPTY", "V9", 0, ""),
            ("REL", "V9", 0, "dir"), ("PARENT", "V9", 0, "/dir/../two"), ("ROOT", "V9", 0, r"\\nas") ] {
            input.push_str(&library_record(lib, engine, level, path));
        }
        input.push_str("@SI:L|MISSING\n@SI:H|V9|0|18\n@SI:P|/short|\n@SI:L|CUT\n@SI:H|V9|0|4\n@SI:P|/dir\n@SI:END");
        let libs = parse_libraries(&input).unwrap();
        assert_eq!(libs.len(), 11);
        assert!(libs.iter().all(|l| l.alias_group.is_none()));
    }

    #[test]
    fn physical_library_cache_never_forwards_private_errors_or_uses_partial_libraries() {
        let parse = |log| super::cache_metadata("读取逻辑库 RAW", log, crate::sas::fast_io::parse_lib_meta_rows);
        let prefix = "@SI:BEGIN\n@SI:P|V9|0|/private/临床\n";
        for log in [
            Err("transport /private/临床".into()),
            Ok(format!("{prefix}ERROR: /private/临床\n@SI:END")),
            Ok(format!("{prefix}@SI:END\n错误：/private/临床")),
            Ok(format!("{prefix}@SI:UNSUPPORTED\n@SI:END")),
            Ok(prefix.into()),
        ] {
            let error = parse(log).unwrap_err();
            assert!(error.contains("RAW") && !error.contains("private") && !error.contains("临床"));
        }
        let (engine, paths) = parse(Ok(format!("{prefix}@SI:P|V9|1|/second\n@SI:END"))).unwrap();
        assert_eq!(engine, "V9");
        assert_eq!(paths, ["/private/临床", "/second"]);
    }

    #[test]
    fn physical_library_refresh_replaces_or_invalidates_workspace_mapping() {
        let mut map = super::LibraryMap::default();
        let log = |dir| format!("@SI:BEGIN\n{}@SI:END", library_record("WORK", "V9", 0, dir));
        map.refresh(Ok(log("/tmp/one"))).unwrap();
        let old = map.directories["WORK"].clone();
        map.refresh(Ok(log("/tmp/two"))).unwrap();
        assert_ne!(map.directories["WORK"], old);
        assert!(map.refresh(Err("transport".into())).is_err());
        assert!(map.directories.is_empty());
        map.refresh(Ok(log("/tmp/three"))).unwrap();
        assert!(map.refresh(Ok("@SI:BEGIN\n@SI:L|WORK".into())).is_err());
        assert!(map.directories.is_empty());
    }

    #[test]
    fn iom_preserves_sas_and_transport_errors() {
        let error = "错误：无法访问 SASHELP.VLIBNAM。";
        assert_eq!(parse_libraries(error).unwrap_err(), error);
        let log = "@SI:BEGIN\n@SI:L|WORK\n  ERROR 22-322: Syntax error.\n@SI:END";
        assert_eq!(parse_libraries(log).unwrap_err(), "ERROR 22-322: Syntax error.");
        let log = "@SI:BEGIN\n@SI:END\nERROR: Access denied";
        assert_eq!(parse_datasets(log).unwrap_err(), "ERROR: Access denied");
        assert!(query_libraries(None).unwrap_err().contains("尚未连接"));
        let err = read_metadata_log(|| Err("FlushLog failed".into())).unwrap_err();
        assert_eq!(err, "FlushLog failed");
    }

    #[test]
    fn iom_rejects_missing_or_malformed_library_records() {
        for log in [
            "", "3  putlog '@SI:BEGIN';\n4  putlog '@SI:END';",
            "@SI:L|WORK\n@SI:END", "@SI:BEGIN\n@SI:L|WORK",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:BEGIN\n@SI:END",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:L|\n@SI:END",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:L|BAD|LIB\n@SI:END",
            "@SI:BEGIN\n@SI:D|WORK|A\n@SI:END",
            "@SI:BEGIN\n@SI:END",
        ] {
            assert!(parse_libraries(log).is_err(), "{log:?}");
        }
    }

    #[test]
    fn iom_parses_member_counts_dates_and_split_multibyte_labels() {
        let log = "@SI:BEGIN\r\n\
                   @SI:D|rawdata1 |数据表\r\n@SI:N| 1.2E3 | 8 | 2030405060.25\r\n\
                   @SI:A|中文|12345678  \r\n@SI:A| 标签,二\t\u{3000}   \r\n\
                   @SI:D|WORK|SECOND\r\n@SI:N|. | 3 | .\r\n@SI:END";
        let members = parse_datasets(log).unwrap();
        assert_eq!(members.len(), 2);
        let first = &members[0];
        assert_eq!((&*first.lib, &*first.name), ("RAWDATA1", "数据表"));
        assert_eq!((first.nobs, first.nvar), (1200, 8));
        assert_eq!(first.modate, "2030405060.25");
        assert_eq!(first.label, "中文|12345678  标签,二\t\u{3000}");
        assert_eq!(members[1].name, "SECOND");
        assert_eq!(members[1].nobs, 0);
        assert!(members[1].label.is_empty());
    }

    #[test]
    fn iom_distinguishes_empty_library_from_incomplete_member_records() {
        assert!(parse_datasets("@SI:BEGIN\rNOTE: 0 rows\r@SI:END").unwrap().is_empty());
        for rows in [
            "@SI:D|WORK|A", "@SI:D|WORK|\n@SI:N|1|2|3", "@SI:A|orphan",
            "@SI:D|WORK|A\n@SI:N|1|2", "@SI:D|WORK|A\n@SI:N|1|2|",
            "@SI:D|WORK|A\n@SI:N|x|2|3", "@SI:D|WORK|A\n@SI:N|1||3",
        ] {
            let log = format!("@SI:BEGIN\n{rows}\n@SI:END");
            assert!(parse_datasets(&log).is_err(), "{log:?}");
        }
    }

    #[test]
    fn iom_drains_oversized_metadata_before_next_submit() {
        let mut chunks = ["x".repeat(32 * 1024 * 1024 + 1), "@SI:END".into(), String::new()].into_iter();
        let err = read_metadata_log(|| Ok(chunks.next().unwrap())).unwrap_err();
        assert!(err.contains("32 MiB"));
        assert_eq!(chunks.len(), 0);
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_row_number_consistency_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "data work.ann_base;\n",
            "  set sashelp.class;\n",
            "run;\n",
            "** @CheckRowNumberConsistency(with=work.ann_base);\n",
            "data work.ann_same;\n",
            "  set sashelp.class;\n",
            "run;\n",
            "/* @CheckRowNumberConsistency(with=work.ann_base) */\n",
            "data work.ann_diff;\n",
            "  set sashelp.class(obs=10);\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 2);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Note
                    && l.text.contains("[SASIDE @CheckRowNumberConsistency]")
                    && l.text.contains("ann_same")
                    && l.text.contains("19")
            }),
            "expected matching NOTE in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("[SASIDE @CheckRowNumberConsistency]")
                    && l.text.contains("ann_diff")
                    && l.text.contains("10")
                    && l.text.contains("19")
            }),
            "expected mismatch WARNING in:\n{raw_log}"
        );
        assert_eq!(summary.warnings, 1, "raw_log:\n{raw_log}");
        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(
            lines.iter().all(|l| !l.text.contains("%macro _saside_chk_nobs")),
            "expected internal macro definition to be filtered"
        );

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_iso8601_date_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckIso8601Date(vars=ok_dtc);\n",
            "data work.iso_ok;\n",
            "  length ok_dtc $32;\n",
            "  ok_dtc = ''; output;\n",
            "  ok_dtc = '2020'; output;\n",
            "  ok_dtc = '2020-01'; output;\n",
            "  ok_dtc = '2020-01-01'; output;\n",
            "  ok_dtc = '2020-01-01T01'; output;\n",
            "  ok_dtc = '2020-01-01T01:01'; output;\n",
            "  ok_dtc = '2020---01'; output;\n",
            "  ok_dtc = '--01'; output;\n",
            "  ok_dtc = '2020-01--T01'; output;\n",
            "  ok_dtc = '2020-01-01T-:01'; output;\n",
            "  ok_dtc = '2020-02-29'; output;\n",
            "  ok_dtc = '--02-29'; output;\n",
            "run;\n",
            "/* @CheckIso8601Date(vars=bad_dtc num_dt no_such_col) */\n",
            "data work.iso_bad;\n",
            "  length bad_dtc $32;\n",
            "  num_dt = 20200101;\n",
            "  bad_dtc = '2020--'; output;\n",
            "  bad_dtc = '2020-01--'; output;\n",
            "  bad_dtc = '2020----'; output;\n",
            "  bad_dtc = '2020-1'; output;\n",
            "  bad_dtc = '2021-02-29'; output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 2);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Note
                    && l.text.contains("[SASIDE @CheckIso8601Date]")
                    && l.text.contains("ok_dtc")
            }),
            "expected NOTE for ok_dtc in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("[SASIDE @CheckIso8601Date]")
                    && l.text.contains("bad_dtc")
                    && l.text.contains("5 条记录")
            }),
            "expected 5-record WARNING for bad_dtc in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("num_dt")
                    && l.text.contains("不是字符型")
            }),
            "expected non-char WARNING for num_dt in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("no_such_col")
                    && l.text.contains("不存在变量")
            }),
            "expected missing-var WARNING for no_such_col in:\n{raw_log}"
        );
        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(
            lines.iter().all(|l| !l.text.contains("%macro _saside_chk_iso8601")),
            "expected internal macro definition to be filtered"
        );

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_regex_enum_and_not_enum_annotations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckRegex(vars=ok_id bad_id num_id, pattern='^[A-Z]{2}-[0-9]{1,3}$');\n",
            "data work.rx_ds;\n",
            "  length ok_id bad_id $16;\n",
            "  num_id = 123;\n",
            "  ok_id = 'AB-12'; bad_id = 'ab-12'; output;\n",
            "  ok_id = 'XY-009'; bad_id = 'AB-1234'; output;\n",
            "  ok_id = ''; bad_id = 'CD-5'; output;\n",
            "run;\n",
            "** @CheckEnum(vars=sex_ok sex_bad, values='F, M');\n",
            "/* @CheckEnum(vars=sex_req, values='F, M', allow_missing=false) */\n",
            "/*\n",
            " * @CheckEnum(vars=sex_cn, values='男|女')\n",
            " * @CheckEnum(vars=sex_num, values='1, 2')\n",
            " */\n",
            "** @CheckNotEnum(vars=flag_ok flag_bad, values='U, UNKNOWN');\n",
            "data work.en_ds;\n",
            "  length sex_ok sex_bad sex_req sex_cn flag_ok flag_bad $16;\n",
            "  sex_ok='F'; sex_bad='F'; sex_req='F'; sex_cn='男'; sex_num=1; flag_ok='Y'; flag_bad='Y'; output;\n",
            "  sex_ok='M'; sex_bad='U'; sex_req='M'; sex_cn='女'; sex_num=2; flag_ok='N'; flag_bad='U'; output;\n",
            "  sex_ok='';  sex_bad='f'; sex_req='';  sex_cn='';  sex_num=.; flag_ok='';  flag_bad='UNKNOWN'; output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 6);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckRegex") && l.text.contains("ok_id")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckRegex") && l.text.contains("bad_id") && l.text.contains("2 条记录")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckRegex") && l.text.contains("num_id") && l.text.contains("不是字符型")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_ok")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckEnum") && l.text.contains("sex_bad") && l.text.contains("2 条记录")), "{raw_log}");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined_warnings.contains("@CheckEnum") && joined_warnings.contains("sex_req") && joined_warnings.contains("<空值>"), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_cn")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_num")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckNotEnum") && l.text.contains("flag_ok")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckNotEnum") && l.text.contains("flag_bad") && l.text.contains("2 条记录")), "{raw_log}");
        assert!(lines.iter().all(|l| !l.text.contains("%macro _saside_chk_regex") && !l.text.contains("%macro _saside_chk_enum")));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_max_length_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckMaxLength(vars=ok_short ok_wide_short bad_over num_v missing_v);\n",
            "data work.ml_ds;\n",
            "  length ok_short $50 ok_wide_short bad_over $300;\n",
            "  num_v = 123;\n",
            "  ok_short = 'hello'; ok_wide_short = repeat('z', 199); bad_over = repeat('x', 200); output;\n",
            "  ok_short = 'world'; ok_wide_short = 'short';           bad_over = repeat('y', 249); output;\n",
            "  ok_short = '';      ok_wide_short = '';                bad_over = repeat('a', 199); output;\n",
            "run;\n",
            "** @CheckMaxLength(max=10);\n",
            "data work.ml_dirty;\n",
            "  length a $5 b $30;\n",
            "  a = 'ok'; b = repeat('b', 14); output;\n",
            "run;\n",
            "** @CheckMaxLength(max=10);\n",
            "data work.ml_clean;\n",
            "  length a $5 b $30;\n",
            "  a = 'ok'; b = repeat('c', 9); output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 3);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("ok_short")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("ok_wide_short")), "{raw_log}");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("bad_over") && joined_warnings.contains("2 条记录") && joined_warnings.contains("250"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("num_v") && joined_warnings.contains("不是字符型"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("missing_v") && joined_warnings.contains("不存在变量"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("work.ml_dirty.b") && joined_warnings.contains("15"), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("work.ml_clean") && l.text.contains("所有字符型变量")), "{raw_log}");
        assert!(lines.iter().all(|l| !l.text.contains("%macro _saside_chk_maxlen")));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_unique_key_not_empty_and_no_missing_annotations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckUniqueKey(by=usubjid visitnum);\n",
            "** @CheckNotEmpty();\n",
            "** @CheckNoMissing(vars=usubjid visitnum);\n",
            "data work.uk_ok;\n",
            "  length usubjid $16;\n",
            "  usubjid='01'; visitnum=1; output;\n",
            "  usubjid='01'; visitnum=2; output;\n",
            "  usubjid='02'; visitnum=1; output;\n",
            "run;\n",
            "** @CheckUniqueKey(by=usubjid visitnum);\n",
            "** @CheckUniqueKey(by=usubjid no_such_key);\n",
            "/* @CheckNoMissing(vars=usubjid trt01p num_miss no_such_var) */\n",
            "data work.uk_dup;\n",
            "  length usubjid trt01p $16;\n",
            "  usubjid='01'; visitnum=2; trt01p='A'; num_miss=1;  output;\n",
            "  usubjid='01'; visitnum=2; trt01p='';  num_miss=.;  output;\n",
            "  usubjid='02'; visitnum=.; trt01p='B'; num_miss=.A; output;\n",
            "  usubjid='02'; visitnum=.; trt01p='B'; num_miss=2;  output;\n",
            "run;\n",
            "** @CheckNotEmpty();\n",
            "** @CheckUniqueKey(by=usubjid);\n",
            "** @CheckNoMissing(vars=usubjid);\n",
            "data work.empty_ds;\n",
            "  length usubjid $16;\n",
            "  usubjid='';\n",
            "  if 0;\n",
            "run;\n",
            "** @CheckNotEmpty(ds=work.empty_view);\n",
            "data work.empty_view / view=work.empty_view;\n",
            "  set work.empty_ds;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 10);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");

        let joined_notes = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Note)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        // work.uk_ok
        assert!(joined_notes.contains("@CheckUniqueKey") && joined_notes.contains("work.uk_ok") && joined_notes.contains("唯一"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNotEmpty") && joined_notes.contains("work.uk_ok") && joined_notes.contains("非空"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_ok.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_ok.visitnum") && joined_notes.contains("无缺失值"), "{raw_log}");

        // work.uk_dup
        assert!(joined_warnings.contains("@CheckUniqueKey") && joined_warnings.contains("work.uk_dup") && joined_warnings.contains("2 组重复") && joined_warnings.contains("4 条记录"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckUniqueKey") && joined_warnings.contains("不存在主键变量 no_such_key"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_dup.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("work.uk_dup.trt01p"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("work.uk_dup.num_miss") && joined_warnings.contains("2 条缺失"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("不存在变量 no_such_var"), "{raw_log}");

        // work.empty_ds & work.empty_view
        assert!(joined_warnings.contains("@CheckNotEmpty") && joined_warnings.contains("work.empty_ds") && joined_warnings.contains("为空（0 条观测）"), "{raw_log}");
        assert!(joined_notes.contains("@CheckUniqueKey") && joined_notes.contains("work.empty_ds") && joined_notes.contains("唯一"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.empty_ds.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNotEmpty") && joined_warnings.contains("work.empty_view") && joined_warnings.contains("为空（0 条观测）"), "{raw_log}");

        // 内部宏代码应被日志过滤器隐藏
        assert!(lines.iter().all(|l| {
            !l.text.contains("%macro _saside_chk_unique")
                && !l.text.contains("%macro _saside_chk_notempty")
                && !l.text.contains("%macro _saside_chk_nomiss")
        }));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn parses_completion_catalog_and_dataset_columns() {
        let catalog_log = concat!(
            "@SI:BEGIN\n",
            "@SI:M|work|dm\n",
            "@SI:M|WORK|AE\n",
            "@SI:M|work|dm\n",
            "@SI:M|sashelp|class\n",
            "@SI:END\n",
        );
        let parsed = parse_completion_catalog(catalog_log).unwrap();
        assert_eq!(
            parsed,
            vec![
                ("SASHELP".to_string(), vec!["class".to_string()]),
                ("WORK".to_string(), vec!["AE".to_string(), "dm".to_string()]),
            ]
        );

        let cols_log = concat!(
            "@SI:BEGIN\n",
            "@SI:C|Name|char|8|$8.\n",
            "@SI:C|Age|num|8|BEST12.\n",
            "@SI:C|Height|num|8|\n",
            "@SI:END\n",
        );
        let cols = parse_dataset_columns(cols_log).unwrap();
        assert_eq!(cols.len(), 3);
        assert_eq!(cols[0].name, "Name");
        assert!(cols[0].is_char);
        assert_eq!(cols[0].length, 8);
        assert_eq!(cols[0].format, "$8.");
        assert!(!cols[1].is_char);
        assert_eq!(cols[2].format, "");
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_loads_completion_catalog_and_dataset_columns() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        engine.submit("data work.saside_comp_test; set sashelp.class; run;".into());
        loop {
            match next() {
                EngineEvent::RunFinished { .. } => break,
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        engine.load_completion_catalog(None);
        let catalog = match next() {
            EngineEvent::CompletionCatalogLoaded(res) => res.expect("catalog ok"),
            other => panic!("expected CompletionCatalogLoaded, got {other:?}"),
        };
        let has_class = catalog.iter().any(|(lib, list)| {
            lib == "SASHELP" && list.iter().any(|m| m.eq_ignore_ascii_case("CLASS"))
        });
        let has_work_test = catalog.iter().any(|(lib, list)| {
            lib == "WORK" && list.iter().any(|m| m.eq_ignore_ascii_case("SASIDE_COMP_TEST"))
        });
        assert!(has_class, "SASHELP.CLASS missing from catalog");
        assert!(has_work_test, "WORK.SASIDE_COMP_TEST missing from catalog");

        engine.load_dataset_columns("SASHELP", "CLASS");
        let cols = match next() {
            EngineEvent::DatasetColumnsLoaded { result, .. } => result.expect("columns ok"),
            other => panic!("expected DatasetColumnsLoaded, got {other:?}"),
        };
        let find = |n: &str| cols.iter().find(|c| c.name.eq_ignore_ascii_case(n));
        assert!(find("Name").is_some_and(|c| c.is_char));
        assert!(find("Sex").is_some_and(|c| c.is_char));
        assert!(find("Age").is_some_and(|c| !c.is_char));
        assert!(find("Height").is_some_and(|c| !c.is_char));
        assert!(find("Weight").is_some_and(|c| !c.is_char));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_layer1_and_layer2_fast_io_optimizations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let lib_dir = dir.path().join("slow_raw");
        let out_rtf = dir.path().join("fast_report.rtf");
        std::fs::create_dir_all(&lib_dir).unwrap();

        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        // 1. Layer 1: 大缓冲 I/O 调优
        engine.apply_io_tuning(true);
        match next() {
            EngineEvent::IoTuningApplied { enabled: true, result } => result.expect("io tuning ok"),
            other => panic!("expected IoTuningApplied, got {other:?}"),
        }

        // 创建测试用外部慢盘库（含两张表）
        let setup = format!(
            "libname slowraw '{}';\n\
             data slowraw.dm; set sashelp.class; run;\n\
             data slowraw.ae; set sashelp.cars(obs=10); run;\n",
            lib_dir.display()
        );
        engine.submit(setup);
        loop {
            match next() {
                EngineEvent::RunFinished { .. } => break,
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        // 2. Layer 1: 增量补全目录查询（仅查 WORK 与 SLOWRAW）
        engine.load_completion_catalog(Some(vec!["WORK".into(), "SLOWRAW".into()]));
        match next() {
            EngineEvent::CompletionCatalogLoaded(Ok(groups)) => {
                assert!(groups.iter().any(|(l, m)| l == "SLOWRAW" && m.iter().any(|x| x.eq_ignore_ascii_case("DM"))));
                assert!(!groups.iter().any(|(l, _)| l == "SASHELP"));
            }
            other => panic!("expected incremental catalog, got {other:?}"),
        }

        // 3. Layer 2: 按表选择性缓存 SLOWRAW.DM，串联库仍能读取未缓存的 SLOWRAW.AE
        engine.cache_library("SLOWRAW", Some(vec!["DM".into()]), false);
        match next() {
            EngineEvent::FastCacheStatus { cached_libs, notice, .. } => {
                let msg = notice.expect("cache ok");
                assert!(msg.contains("SLOWRAW"), "{msg}");
                assert_eq!(cached_libs.len(), 1);
                assert_eq!(cached_libs[0].cached_tables, 1);
                assert!(!cached_libs[0].full_cached);
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        engine.submit("data work.chk_both; set slowraw.dm(obs=3); run; data work.chk_ae; set slowraw.ae(obs=3); run;".into());
        loop {
            match next() {
                EngineEvent::RunFinished { datasets, .. } => {
                    let list = datasets.expect("datasets ok");
                    assert!(list.iter().any(|d| d.name.eq_ignore_ascii_case("CHK_BOTH") && d.nobs == 3));
                    assert!(list.iter().any(|d| d.name.eq_ignore_ascii_case("CHK_AE") && d.nobs == 3));
                    break;
                }
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        // 4. Layer 2: SASFILE LOAD / CLOSE
        engine.sasfile_pin("SLOWRAW", "DM", true);
        match next() {
            EngineEvent::FastCacheStatus { sasfile_pins, notice, .. } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert_eq!(sasfile_pins, vec![("SLOWRAW".to_string(), "DM".to_string())]);
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }
        engine.sasfile_pin("SLOWRAW", "DM", false);
        match next() {
            EngineEvent::FastCacheStatus { sasfile_pins, notice, .. } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert!(sasfile_pins.is_empty());
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        // 5. Layer 2: 清除缓存并恢复可写原路径
        engine.clear_all_fast_cache();
        match next() {
            EngineEvent::FastCacheStatus { cached_libs, sasfile_pins, notice, .. } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert!(cached_libs.is_empty());
                assert!(sasfile_pins.is_empty());
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        // 6. Layer 2: ODS 高速暂存 -> WORK 落盘 -> fcopy 回传 -> RTF 页码校验
        let ods_src = format!(
            "ods rtf file='{}';\n\
             proc print data=sashelp.class(obs=5); run;\n\
             ods rtf close;\n",
            out_rtf.display()
        );
        let staged = crate::sas::fast_io::stage_ods_outputs(&ods_src);
        assert_eq!(staged.staged_count, 1);
        engine.submit(staged.code);
        let mut raw_log = String::new();
        let mut out_files = Vec::new();
        let mut rtf_checks = Vec::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(f) => out_files = f,
                EngineEvent::RtfPageChecks(c) => rtf_checks = c,
                EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(out_rtf.is_file(), "staged RTF not flushed back!\n{raw_log}");
        assert!(out_files.iter().any(|f| f.file_name().eq_ignore_ascii_case("fast_report.rtf")), "{out_files:?}");
        assert_eq!(rtf_checks.len(), 1, "{rtf_checks:?}");
        assert!(rtf_checks[0].result.is_ok(), "{rtf_checks:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn reset_libraries_closes_old_workspace_before_reconnecting() {
        use std::cell::RefCell;
        use super::LibraryInfo;
        let mut ws = Some("old");
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Ok("new")
            },
            |new_ws| {
                steps.borrow_mut().push(format!("query:{new_ws}"));
                Ok(vec![LibraryInfo { name: "SASHELP".into(), ..Default::default() }, LibraryInfo { name: "WORK".into(), ..Default::default() }])
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["close:old", "create", "query:new"]);
        assert_eq!(ws, Some("new"));
        assert!(reconnected);
        assert!(libraries.is_ok());
        assert!(notice.unwrap().contains("已重连 SAS 服务器"));
    }

    #[test]
    fn reset_libraries_destroys_old_workspace_and_reports_disconnect_on_reconnect_failure() {
        use std::cell::RefCell;
        let mut ws = Some("old");
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Err::<&str, String>("connect timeout".to_string())
            },
            |_| {
                steps.borrow_mut().push("query".to_string());
                Ok(vec![])
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["close:old", "create"]);
        assert_eq!(ws, None);
        assert!(!reconnected);
        assert!(libraries.is_err());
        assert!(notice.unwrap_err().contains("connect timeout"));
    }

    #[test]
    fn reset_libraries_keeps_new_session_on_query_error_and_connects_from_none() {
        use std::cell::RefCell;
        let mut ws: Option<&str> = None;
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Ok("fresh")
            },
            |new_ws| {
                steps.borrow_mut().push(format!("query:{new_ws}"));
                Err("VLIBNAM failed".to_string())
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["create", "query:fresh"]);
        assert_eq!(ws, Some("fresh"));
        assert!(reconnected);
        assert_eq!(libraries.unwrap_err(), "VLIBNAM failed");
        assert!(notice.unwrap_err().contains("VLIBNAM failed"));
    }

    #[test]
    fn session_state_parses_english_chinese_max_and_ignores_echoes() {
        use super::{ObsSetting, ReplaceSetting, SessionState};

        let code = SessionState::read_code("");
        assert!(code.lines().all(|l| l.len() <= 85), "{code}");
        let sample_obs = "@SI:OBS|9223372036854775807|Shipped Default";
        let sample_sys = "@SI:SYS|0|NOREPLACE|Internal";
        assert!(sample_obs.len() < 64 && sample_sys.len() < 64);

        let log_en = concat!(
            "1 %put @SI:OBS|%sysfunc(getoption(obs))|%sysfunc(getoption(obs,howset));\n",
            "2 %put @SI:SYS|&syscc|%sysfunc(getoption(replace))|%sysfunc(getoption(replace,howset));\n",
            "@SI:OBS|9223372036854775807|Shipped Default\n",
            "@SI:SYS|4|REPLACE|Shipped Default\n",
        );
        let st = SessionState::parse(log_en).unwrap();
        assert_eq!(st.obs, ObsSetting::Count(9_223_372_036_854_775_807));
        assert!(ObsSetting::Max.matches(&st.obs));
        assert_eq!(st.syscc, 4);
        assert_eq!(st.replace, ReplaceSetting::Replace);
        assert!(!st.is_poisoned());

        let log_max_poison_en = "@SI:OBS|MAX|Config\n@SI:SYS|0|REPLACE|Config\n";
        let st_max = SessionState::parse(log_max_poison_en).unwrap();
        assert_eq!(st_max.obs, ObsSetting::Max);
        assert!(!st_max.is_poisoned());

        let st_en_poison = SessionState::parse(
            "@SI:OBS|0|Internal\n@SI:SYS|1012|NOREPLACE|Internal\n",
        )
        .unwrap();
        assert!(st_en_poison.internal_stop && st_en_poison.internal_noreplace);
        assert!(st_en_poison.is_poisoned());

        let st_zh_poison = SessionState::parse(
            "@SI:OBS|0|内部\n@SI:SYS|1012|NOREPLACE|内部\n",
        )
        .unwrap();
        assert!(st_zh_poison.internal_stop && st_zh_poison.internal_noreplace);
        assert!(st_zh_poison.is_poisoned());

        let st_user = SessionState::parse(
            "@SI:OBS|0|Options Statement\n@SI:SYS|7|NOREPLACE|Options Statement\n",
        )
        .unwrap();
        assert!(!st_user.internal_stop && !st_user.internal_noreplace);
        assert!(!st_user.is_poisoned());
    }

    #[test]
    fn session_state_recovery_prefix_restores_obs_replace_and_optional_syscc() {
        use super::{ObsSetting, ReplaceSetting, SessionState};
        assert_eq!(
            SessionState::build_recovery_prefix(&ObsSetting::Max, ReplaceSetting::Replace, None),
            "options obs=max replace;\n"
        );
        assert_eq!(
            SessionState::build_recovery_prefix(
                &ObsSetting::Count(120),
                ReplaceSetting::NoReplace,
                Some(4)
            ),
            "options obs=120 noreplace;\n%let syscc=4;\n"
        );
    }

    #[test]
    fn listing_gpath_analysis_handles_comments_strings_custom_and_reopen() {
        use super::{ListingGpathEffect, analyze_listing_gpath_effect, code_may_reopen_listing};

        let only_comments_and_strings = concat!(
            "/* ods listing gpath='C:\\ignored'; */\n",
            "* ods listing gpath='C:\\ignored2';\n",
            "data _null_; x=\"ods listing gpath='C:\\ignored3';\"; run;\n",
        );
        assert_eq!(
            analyze_listing_gpath_effect(only_comments_and_strings),
            ListingGpathEffect::Unchanged
        );
        assert!(!code_may_reopen_listing(only_comments_and_strings, &[]));

        let custom = "ods listing gpath=\"D:\\plots\"; proc sgplot data=sashelp.class; vbar sex; run;";
        assert_eq!(analyze_listing_gpath_effect(custom), ListingGpathEffect::UserCustom);
        assert!(code_may_reopen_listing(custom, &[]));

        let reopen = "ods listing close; ods rtf file='a.rtf'; ods rtf close; ods listing;";
        assert_eq!(analyze_listing_gpath_effect(reopen), ListingGpathEffect::ResetToDefault);
        assert!(code_may_reopen_listing(reopen, &[]));

        let ev = super::com::OdsFileEvent {
            dest: "RTF".into(),
            sub_type: String::new(),
            path: "a.rtf".into(),
        };
        assert!(code_may_reopen_listing("data a; x=1; run;", &[ev]));
    }

    #[test]
    fn workspace_init_and_gpath_scripts_are_safe_and_preserve_notes() {
        let init = super::build_init_workspace_session_code();
        assert!(init.contains("options nonotes nosyntaxcheck;"), "{init}");
        assert!(init.contains("sashelp.vdest(obs=max keep=destination)"), "{init}");
        assert!(init.contains("quote(strip(pathname('work')), \"'\")"), "{init}");
        assert!(init.contains("options &_si_n;"), "{init}");

        let ensure = super::build_ensure_listing_gpath_code();
        assert!(!ensure.contains("nosyntaxcheck"), "{ensure}");
        assert!(ensure.contains("sashelp.vdest(obs=max keep=destination)"), "{ensure}");
        assert!(ensure.contains("quote(strip(pathname('work')), \"'\")"), "{ensure}");
        assert!(ensure.contains("options &_si_n;"), "{ensure}");
    }

    #[test]
    fn metadata_recovery_predicate_only_matches_incomplete_non_error_logs() {
        use super::metadata_log_needs_syntaxcheck_recovery;
        assert!(metadata_log_needs_syntaxcheck_recovery(""));
        assert!(metadata_log_needs_syntaxcheck_recovery(
            "NOTE: The SAS System stopped processing this step because of errors.\n"
        ));
        assert!(metadata_log_needs_syntaxcheck_recovery("1 putlog '@SI:END';\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("@SI:BEGIN\n@SI:END\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("ERROR: Access denied.\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("错误：无法访问。\n"));
    }

    #[test]
    fn parse_dataset_filter_handles_where_if_bare_semicolon_and_rejects_multi_stmt() {
        use super::{DatasetFilterMode, ParsedDatasetFilter, parse_dataset_filter};

        assert_eq!(parse_dataset_filter("").unwrap(), None);
        assert_eq!(parse_dataset_filter("   \t ; ; ").unwrap(), None);
        for expr in ["年龄 > 12", "X年龄 = 12", "if 年龄 > 12"] {
            assert!(parse_dataset_filter(expr).unwrap().is_some());
        }

        assert_eq!(
            parse_dataset_filter("sex = 'F' and age > 12").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "sex = 'F' and age > 12".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("  where age > 12; ").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "age > 12".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("WHERE=(age > 12)").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "(age > 12)".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("where(sex='M')").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "(sex='M')".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if find(name, 'a', 'i') > 0;").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::If,
                expr: "find(name, 'a', 'i') > 0".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if(age >= 13)").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::If,
                expr: "(age >= 13)".into(),
            })
        );
        // Column names starting with where/if must NOT be stripped.
        assert_eq!(
            parse_dataset_filter("where_flag = 1").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "where_flag = 1".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if_ind = 'Y'").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "if_ind = 'Y'".into(),
            })
        );
        // Quoted semicolons and block comments are allowed.
        assert_eq!(
            parse_dataset_filter("note = 'a;b' /* c;d */").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "note = 'a;b' /* c;d */".into(),
            })
        );
        // Empty keyword body and multiple statements are rejected.
        assert!(parse_dataset_filter("where ;").is_err());
        assert!(parse_dataset_filter("where=").is_err());
        assert!(parse_dataset_filter("if   ").is_err());
        assert!(parse_dataset_filter("age > 12; sex = 'F'").is_err());
    }

    #[test]
    fn build_filtered_dataset_code_and_error_helpers() {
        use super::{
            build_cleanup_filtered_dataset_code, build_filtered_dataset_code,
            extract_sas_error_message, is_where_unsupported_error,
        };

        let wcode = build_filtered_dataset_code("WORK", "CLASS", false, "age > 12", 50_000);
        assert!(wcode.contains("data work._si_flt_tmp(drop=__saside_filter_n__);"), "{wcode}");
        assert!(wcode.contains("set WORK.CLASS(obs=max);"), "{wcode}");
        assert!(wcode.contains("where (age > 12);"), "{wcode}");
        assert!(wcode.contains("if __saside_filter_n__ > 50001 then stop;"), "{wcode}");
        assert!(wcode.contains("options &_si_n;"), "{wcode}");

        let icode = build_filtered_dataset_code("RAW", "AE", true, "find(aeterm,'head','i')>0", 10);
        assert!(icode.contains("if (find(aeterm,'head','i')>0);"), "{icode}");
        assert!(icode.contains("if __saside_filter_n__ > 11 then stop;"), "{icode}");

        let cleanup = build_cleanup_filtered_dataset_code();
        assert!(cleanup.contains("delete _si_flt_tmp (memtype=data);"), "{cleanup}");

        assert!(is_where_unsupported_error("ERROR: Function FIND is not supported in WHERE clause."));
        assert!(is_where_unsupported_error("ERROR: WHERE clause operator not valid."));
        assert!(is_where_unsupported_error("错误：WHERE 子句中不支持函数 FIND。"));
        assert!(!is_where_unsupported_error("ERROR: Variable BAD_VAR is not on file."));
        assert!(!is_where_unsupported_error("ERROR 22-322: Syntax error."));

        let log = "NOTE: something\nERROR: Variable BAD is not on file.\n错误：第二行\nERROR: 第三行\nERROR: 第四行\n";
        assert_eq!(
            extract_sas_error_message(log).as_deref(),
            Some("ERROR: Variable BAD is not on file.\n错误：第二行\nERROR: 第三行")
        );
        assert_eq!(extract_sas_error_message("NOTE: ok\nWARNING: warn\n"), None);
    }

    #[test]
    fn parse_sasautos_log_handles_filerefs_chunks_and_quotes() {
        let log = "\
@SI:BEGIN
@SI:O|(SASAUTOS 'C
@SI:O|:\\共享 宏库\\macr
@SI:O|os')
@SI:F|SASAUTOS
@SI:P|D:\\corp\\auto
@SI:P|_one
@SI:F|
@SI:P|/opt/sas/mac
@SI:P|ros_two
@SI:F|OTHER
@SI:P|D:\\ignored
@SI:END
";
        let dirs = super::parse_sasautos_log(log).unwrap();
        assert_eq!(
            dirs,
            vec![
                r"D:\corp\auto_one".to_string(),
                "/opt/sas/macros_two".to_string(),
                r"C:\共享 宏库\macros".to_string(),
            ]
        );
    }

    #[test]
    fn parse_remote_sasautos_files_joins_unix_and_windows_paths() {
        let remote_dirs = vec![
            "/opt/sas/macros/".to_string(),
            r"D:\server\macros\".to_string(),
        ];
        let log = "\
@SI:BEGIN
@SI:D|0
@SI:M|m_very_long_
@SI:M|name.SAS
@SI:E|
@SI:M|readme.txt
@SI:E|
@SI:D|1
@SI:M|m_chklog.sas
@SI:E|
@SI:END
";
        let files = super::parse_remote_sasautos_files(log, &remote_dirs).unwrap();
        assert_eq!(
            files.get("m_very_long_name"),
            Some(&vec!["/opt/sas/macros/m_very_long_name.SAS".to_string()])
        );
        assert_eq!(
            files.get("m_chklog"),
            Some(&vec![r"D:\server\macros\m_chklog.sas".to_string()])
        );
        assert!(!files.contains_key("readme"));
    }

    #[test]
    fn build_dataset_page_code_supports_unfiltered_and_filtered_ranges() {
        use super::{build_cleanup_page_dataset_code, build_dataset_page_code};
        let raw = build_dataset_page_code("RAW", "ADAE", None, 2_000, 1_000);
        assert!(raw.contains("data work._si_pg_tmp;"), "{raw}");
        assert!(raw.contains("set RAW.ADAE(firstobs=2001 obs=3001);"), "{raw}");
        assert!(raw.contains("options nonotes;"), "{raw}");

        let w = build_dataset_page_code("WORK", "CLASS", Some((false, "age > 12")), 1_000, 500);
        assert!(w.contains("where (age > 12);"), "{w}");
        assert!(w.contains("if __saside_pg_n__ > 1000 then output;"), "{w}");
        assert!(w.contains("if __saside_pg_n__ > 1501 then stop;"), "{w}");

        let i = build_dataset_page_code("WORK", "CLASS", Some((true, "find(name,'a')>0")), 0, 100);
        assert!(i.contains("if (find(name,'a')>0);"), "{i}");
        assert!(i.contains("if __saside_pg_n__ > 0 then output;"), "{i}");
        assert!(i.contains("if __saside_pg_n__ > 101 then stop;"), "{i}");

        let cleanup = build_cleanup_page_dataset_code();
        assert!(cleanup.contains("delete _si_pg_tmp (memtype=data);"), "{cleanup}");
    }

    #[test]
    fn diff_custom_format_detection_and_extraction() {
        use super::{column_needs_sas_format, extract_formatted_diff_columns, DatasetPayload};
        use crate::diff::ColumnMeta;

        let meta = |name: &str, is_numeric: bool, format: &str, varnum: usize| ColumnMeta {
            name: name.into(),
            is_numeric,
            length: 8,
            label: String::new(),
            format: format.into(),
            varnum,
        };

        let vars = vec![
            meta("ID", true, "", 1),
            meta("DT", true, "DATE9.", 2),
            meta("AMT", true, "8.2", 3),
            meta("BESTV", true, "BEST12.", 4),
            meta("FLAG", true, "STATUS.", 5),
            meta("PVAL", true, "PVALUE6.4", 6),
            meta("NAME", false, "$20.", 7),
            meta("NOTE", false, "$CHAR16.", 8),
            meta("ARM", false, "$GROUP.", 9),
            meta("UP", false, "$UPCASE.", 10),
        ];
        assert!(!column_needs_sas_format(&vars[0]));
        assert!(!column_needs_sas_format(&vars[1]));
        assert!(!column_needs_sas_format(&vars[2]));
        assert!(!column_needs_sas_format(&vars[3]));
        assert!(column_needs_sas_format(&vars[4]));
        assert!(column_needs_sas_format(&vars[5]));
        assert!(!column_needs_sas_format(&vars[6]));
        assert!(!column_needs_sas_format(&vars[7]));
        assert!(column_needs_sas_format(&vars[8]));
        assert!(column_needs_sas_format(&vars[9]));

        // None payload -> all None
        assert!(extract_formatted_diff_columns(&vars, 2, None).iter().all(Option::is_none));

        // Matching payload with reordered/mixed-case columns
        let payload = DatasetPayload {
            columns: vec![
                "arm".into(),
                "id".into(),
                "FLAG".into(),
                "pval".into(),
                "UP".into(),
            ],
            rows: vec![
                vec!["甲组".into(), "1".into(), "Yes".into(), "<.0001".into(), "ABC".into()],
                vec!["乙组".into(), "2".into(), "Unknown".into(), "0.0421".into(), "XYZ".into()],
            ],
            truncated: false,
        };
        let extracted = extract_formatted_diff_columns(&vars, 2, Some(&payload));
        assert!(extracted[0].is_none());
        assert!(extracted[1].is_none());
        assert!(extracted[2].is_none());
        assert!(extracted[3].is_none());
        assert_eq!(extracted[4].as_deref(), Some(&["Yes".into(), "Unknown".into()][..]));
        assert_eq!(extracted[5].as_deref(), Some(&["<.0001".into(), "0.0421".into()][..]));
        assert!(extracted[6].is_none());
        assert!(extracted[7].is_none());
        assert_eq!(extracted[8].as_deref(), Some(&["甲组".into(), "乙组".into()][..]));
        assert_eq!(extracted[9].as_deref(), Some(&["ABC".into(), "XYZ".into()][..]));

        // Row-count mismatch -> all None
        assert!(extract_formatted_diff_columns(&vars, 3, Some(&payload)).iter().all(Option::is_none));
    }

    #[test]
    fn tfl_projection_code_places_keep_safely_with_and_without_filter() {
        use super::dataset_io::build_tfl_projection_code;
        let no_filt = build_tfl_projection_code("ADAM", "ADSL", &["USUBJID", "TRT01AN", "TRT01A"], None);
        assert!(no_filt.contains("data work._si_tfl_tmp(keep=USUBJID TRT01AN TRT01A);"));
        assert!(no_filt.contains("set ADAM.ADSL(obs=max keep=USUBJID TRT01AN TRT01A);"));

        let with_where = build_tfl_projection_code(
            "ADAM",
            "ADAE",
            &["USUBJID", "AEBODSYS", "AEDECOD"],
            Some((false, "TRTEMFL='Y'")),
        );
        assert!(with_where.contains("data work._si_tfl_tmp(keep=USUBJID AEBODSYS AEDECOD);"));
        assert!(with_where.contains("set ADAM.ADAE(obs=max);"));
        assert!(!with_where.contains("set ADAM.ADAE(obs=max keep="));
        assert!(with_where.contains("where (TRTEMFL='Y');"));

        let with_if = build_tfl_projection_code(
            "ADAM",
            "ADSL",
            &["USUBJID", "TRT01AN", "TRT01A"],
            Some((true, "SAFFL='Y'")),
        );
        assert!(with_if.contains("if (SAFFL='Y');"));

        let shift_with_where = build_tfl_projection_code(
            "ADAM",
            "ADLB",
            &["USUBJID", "PARAM", "PARAMN", "BNRIND", "ANRIND", "AVISIT", "AVISITN"],
            Some((false, "ABLFL ne 'Y'")),
        );
        assert!(shift_with_where.contains(
            "data work._si_tfl_tmp(keep=USUBJID PARAM PARAMN BNRIND ANRIND AVISIT AVISITN);"
        ));
        assert!(shift_with_where.contains("set ADAM.ADLB(obs=max);"));
        assert!(shift_with_where.contains("where (ABLFL ne 'Y');"));

        let chg_with_where = build_tfl_projection_code(
            "ADAM",
            "ADLB",
            &["USUBJID", "PARAM", "PARAMN", "AVISIT", "AVISITN", "AVAL", "BASE", "CHG", "PCHG", "ABLFL"],
            Some((false, "ANL01FL='Y'")),
        );
        assert!(chg_with_where.contains(
            "data work._si_tfl_tmp(keep=USUBJID PARAM PARAMN AVISIT AVISITN AVAL BASE CHG PCHG ABLFL);"
        ));
        assert!(chg_with_where.contains("set ADAM.ADLB(obs=max);"));
        assert!(chg_with_where.contains("where (ANL01FL='Y');"));

        let baseline_single_read = build_tfl_projection_code(
            "ADAM",
            "ADSL",
            &["USUBJID", "TRT01AN", "TRT01A", "AGE", "SEX", "BMIBL"],
            Some((false, "SAFFL='Y'")),
        );
        assert!(baseline_single_read.contains(
            "data work._si_tfl_tmp(keep=USUBJID TRT01AN TRT01A AGE SEX BMIBL);"
        ));
        assert!(baseline_single_read.contains("where (SAFFL='Y');"));
    }

