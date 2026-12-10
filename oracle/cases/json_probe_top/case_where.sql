select jsonb_build_object('v', case when count(*) >= 0 then jsonb_extract_path_text('{}', 'a') end) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
