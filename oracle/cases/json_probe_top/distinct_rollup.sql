select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) as j from docs where jsonb_extract_path_text('{}', 'a') is not null group by distinct rollup (docs.a)
