select jsonb_build_object('v', jsonb_extract_path_text('{}', 'a')) as j from docs full join other on jsonb_extract_path_text('{}', 'a') is not null
