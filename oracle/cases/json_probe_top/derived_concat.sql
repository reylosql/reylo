select s.j from (select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a') || count(*)::text) as j from docs join other on jsonb_extract_path_text('{}', 'a') is not null) s
