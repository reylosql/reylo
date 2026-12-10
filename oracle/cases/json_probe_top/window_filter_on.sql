select jsonb_agg(jsonb_build_object('v', jsonb_extract_path_text('{}', 'a'))) filter (where true) over () as j from docs join other on jsonb_extract_path_text('{}', 'a') is not null having true
