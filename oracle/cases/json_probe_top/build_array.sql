select jsonb_build_array(jsonb_extract_path_text('{}', 'a') || count(*)::text) as j from docs where jsonb_extract_path_text('{}', 'a') is not null
