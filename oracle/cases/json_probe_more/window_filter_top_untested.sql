select jsonb_agg(jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'))) filter (where jsonb_extract_path_text('{}', 'a') is not null) over () as j from docs having true
